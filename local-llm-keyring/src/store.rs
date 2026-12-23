//! The API key and the runs reported on the connection, in the tool's compartment.
//!
//! The compartment is the tool's of the scope `template`: the tool is one container for every
//! agent that declares its template, and runs for no one agent, so it has no compartment of the
//! scope `instance`, and its template's is its alone.

use diverge_sdk::container_proxy::inside::{Client, Scope};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio::sync::OnceCell;

use crate::failure::Failure;

/// Every statement that readies the store, in order; each makes what is absent, so readying it
/// again is nothing.
///
/// 1. **The API key is the newest row** of `llk_keys`. A key set is a new row, and the rows before
///    it are deleted. A server that needs no key has no row.
/// 2. **A run is one row** of `llk_runs`, reported by an agent that used the connection. Only the
///    newest [`KEEP_RUNS`] are kept.
/// 3. **A setting is one row** of `llk_config`, named by a path and carrying a version: what a
///    `db:` reference resolves to, and what a check-and-set write moves on (see `config`).
const STATEMENTS: [&str; 7] = [
    "create table if not exists llk_keys (
        id bigserial primary key,
        api_key text not null
    )",
    "create table if not exists llk_runs (
        \"index\" bigserial primary key,
        at timestamptz not null default now(),
        model text,
        status text not null check (status in ('success', 'authorization_failure', 'unreachable', 'model_not_found', 'usage_limited', 'error'))
    )",
    "create table if not exists llk_config (
        path text primary key,
        version bigint not null,
        doc jsonb not null,
        updated timestamptz not null default now()
    )",
    "create table if not exists llk_profiles (
        name text primary key,
        capacity integer not null check (capacity >= 1),
        draining boolean not null default false
    )",
    "create table if not exists llk_leases (
        id uuid primary key default gen_random_uuid(),
        profile text not null references llk_profiles (name) on delete cascade,
        run_id text,
        agent text,
        created_at timestamptz not null default now(),
        expires_at timestamptz not null
    )",
    "create index if not exists llk_leases_live on llk_leases (profile, expires_at)",
    "create table if not exists llk_wards (
        name text primary key,
        doc jsonb not null,
        updated timestamptz not null default now()
    )",
];

/// How many runs are kept.
pub const KEEP_RUNS: i64 = 1000;

const SET_KEY: &str = "insert into llk_keys (api_key) values ($1) returning id";
const FORGET_KEYS_BEFORE: &str = "delete from llk_keys where id < $1";
const FORGET_KEYS: &str = "delete from llk_keys";
const KEY: &str = "select id, api_key from llk_keys order by id desc limit 1";
const ADD_RUN: &str = "insert into llk_runs (model, status) values ($1, $2) returning \"index\"";
const TRIM_RUNS: &str =
    "delete from llk_runs where \"index\" <= (select max(\"index\") from llk_runs) - $1";
const RUNS: &str = "select \"index\", to_char(at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), model, status from llk_runs \
    where ($1::bigint is null or \"index\" < $1) order by \"index\" desc limit $2";

/// The row a `db:` reference names, at the version asked for (any when none is). The document
/// comes back as text: the crate's sqlx has no `json` feature, and one parse in Rust is cheaper
/// than a dependency for it.
const CONFIG: &str = "select version, doc::text from llk_config where path = $1 and ($2::bigint is null or version = $2)";

/// Check-and-set: a first write is version 1; a later one moves the version on, and only while the
/// row is still at the version the caller expected. No row answered means the expectation had
/// moved, and the caller is refused.
const SET_CONFIG: &str = "insert into llk_config (path, version, doc) values ($1, 1, $3::jsonb)
    on conflict (path) do update set version = llk_config.version + 1, doc = excluded.doc, updated = now()
    where $2::bigint is null or llk_config.version = $2
    returning version";

/// The API key, as a run is handed it.
#[derive(Debug, Clone)]
pub struct Key {
    pub id: i64,
    pub secret: String,
}

/// One reported run, as it is listed.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Run {
    pub index: i64,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub status: String,
}

/// The pool, made on the first use that needs the database, with the tables ensured. A failure
/// leaves nothing behind, so the next use tries again.
#[derive(Default)]
pub struct Store {
    pool: OnceCell<PgPool>,
    /// A database named outright: for tests against a Postgres of one's own. In the container it is
    /// absent, and the proxy's loopback pgwire is used.
    url: Option<String>,
}

impl Store {
    /// A store on a Postgres named by URL, for tests.
    #[allow(dead_code)]
    pub fn on(url: String) -> Store {
        Store {
            pool: OnceCell::new(),
            url: Some(url),
        }
    }

    pub(crate) async fn pool(&self, client: &Client) -> Result<&PgPool, Failure> {
        self.pool
            .get_or_try_init(|| async {
                let url = match &self.url {
                    Some(url) => url.clone(),
                    None => client.postgres_url(Scope::Template),
                };
                let pool = PgPoolOptions::new()
                    .max_connections(4)
                    .connect(&url)
                    .await?;
                for statement in STATEMENTS {
                    sqlx::query(statement).execute(&pool).await?;
                }
                Ok::<_, Failure>(pool)
            })
            .await
    }

    /// Set the API key, in place of any there was: a new row, and the rows before it deleted, in one transaction.
    pub async fn set_key(&self, client: &Client, api_key: &str) -> Result<(), Failure> {
        let mut transaction = self.pool(client).await?.begin().await?;
        let (id,): (i64,) = sqlx::query_as(SET_KEY)
            .bind(api_key)
            .fetch_one(&mut *transaction)
            .await?;
        sqlx::query(FORGET_KEYS_BEFORE)
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Forget the API key. Whether there was one.
    pub async fn clear_key(&self, client: &Client) -> Result<bool, Failure> {
        Ok(sqlx::query(FORGET_KEYS)
            .execute(self.pool(client).await?)
            .await?
            .rows_affected()
            > 0)
    }

    /// The API key that is set, where one is.
    pub async fn key(&self, client: &Client) -> Result<Option<Key>, Failure> {
        let row: Option<(i64, String)> = sqlx::query_as(KEY)
            .fetch_optional(self.pool(client).await?)
            .await?;
        Ok(row.map(|(id, secret)| Key { id, secret }))
    }

    /// Record a run.
    pub async fn add_run(
        &self,
        client: &Client,
        model: Option<&str>,
        status: &str,
    ) -> Result<(), Failure> {
        let pool = self.pool(client).await?;
        let _: (i64,) = sqlx::query_as(ADD_RUN)
            .bind(model)
            .bind(status)
            .fetch_one(pool)
            .await?;
        sqlx::query(TRIM_RUNS).bind(KEEP_RUNS).execute(pool).await?;
        Ok(())
    }

    /// Runs, newest first, older than `before` where one is given.
    pub async fn runs(
        &self,
        client: &Client,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<Run>, Failure> {
        let rows: Vec<(i64, String, Option<String>, String)> = sqlx::query_as(RUNS)
            .bind(before)
            .bind(limit)
            .fetch_all(self.pool(client).await?)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(index, at, model, status)| Run {
                index,
                at,
                model,
                status,
            })
            .collect())
    }

    /// The document a `db:` path names, at the version asked for (any when none is). `None` when
    /// there is no such row, or not at that version.
    pub async fn config(
        &self,
        client: &Client,
        path: &str,
        version: Option<i64>,
    ) -> Result<Option<(i64, serde_json::Value)>, Failure> {
        let row: Option<(i64, String)> = sqlx::query_as(CONFIG)
            .bind(path)
            .bind(version)
            .fetch_optional(self.pool(client).await?)
            .await?;
        row.map(|(at, text)| {
            serde_json::from_str(&text)
                .map(|document| (at, document))
                .map_err(|error| Failure::Store(format!("the stored document is not JSON: {error}")))
        })
        .transpose()
    }

    /// Write a document, check-and-set. `None` means the row had moved on: the caller's expectation
    /// was not the version that is there.
    pub async fn set_config(
        &self,
        client: &Client,
        path: &str,
        expected: Option<i64>,
        document: &serde_json::Value,
    ) -> Result<Option<i64>, Failure> {
        let text = serde_json::to_string(document)
            .map_err(|error| Failure::Store(format!("the document is not JSON: {error}")))?;
        let row: Option<(i64,)> = sqlx::query_as(SET_CONFIG)
            .bind(path)
            .bind(expected)
            .bind(text)
            .fetch_optional(self.pool(client).await?)
            .await?;
        Ok(row.map(|(version,)| version))
    }
}

/// How an API key is shown: whether it is set, and, for a key long enough that its last four
/// characters give nothing away, those.
pub fn ending(secret: &str) -> Option<String> {
    let characters: Vec<char> = secret.chars().collect();
    (characters.len() >= 16).then(|| characters[characters.len() - 4..].iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ending_hides_short_keys() {
        assert_eq!(ending("sk-1234"), None);
        assert_eq!(ending("sk-abcdefghijklmnop1234").as_deref(), Some("1234"));
    }
}
