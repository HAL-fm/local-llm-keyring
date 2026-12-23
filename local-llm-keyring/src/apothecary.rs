//! The lease authority: a slot on one profile, until a time.
//!
//! A lease is not a permission. It says *this run may occupy one slot on profile X until T*, and
//! capacity is counted from **live leases inside one transaction** holding
//! `pg_advisory_xact_lock(hashtext(profile))`, so two callers cannot both believe they own the
//! last slot. Expired leases are swept before every count, so nobody is shown a slot held by a
//! lapsed lease, and a draining profile admits nobody new while honouring what it gave out.
//!
//! The **contract is not here**. A ward's `hospital.profile/v1` contract — allowlist, concurrency,
//! residency, fallback — stays in the wards side; this keeps only the capacity that contract
//! implies. That is what makes "an alteration downstream of Bao moves leasability" true without
//! anything downstream of Bao changing.
//!
//! Ported from `apothecary.py`, which kept leases in Redis db 1 with one Lua script doing
//! expire-then-count-then-add; here that is one transaction against the tool's own `template`
//! compartment. The container may stop and start; the leases survive, because the table does.

use diverge_sdk::container_proxy::inside::Client;
use serde_json::{json, Map, Value};

use crate::store::Store;

/// The ttl a lease takes when the caller names none.
pub const DEFAULT_TTL: i64 = 300;
/// The bounds of a ttl, in seconds.
pub const TTL_MIN: i64 = 1;
pub const TTL_MAX: i64 = 86_400;

/// Every timestamp is read as text in UTC: the crate's sqlx has no chrono feature, and a board
/// wants a string anyway.
const SWEEP: &str = "delete from llk_leases where expires_at <= now()";

const BOARD: &str = "select p.name, p.capacity, p.draining,
        (select count(*) from llk_leases l where l.profile = p.name and l.expires_at > now())
    from llk_profiles p order by p.name";

const SEED: &str = "insert into llk_profiles (name, capacity, draining) values ($1, $2, $3)
    on conflict (name) do nothing";

const LOCK: &str = "select pg_advisory_xact_lock(hashtext($1))";
const PROFILE: &str = "select capacity, draining from llk_profiles where name = $1";
const LIVE: &str = "select count(*) from llk_leases where profile = $1 and expires_at > now()";
const TAKE: &str = "insert into llk_leases (profile, run_id, agent, expires_at)
    values ($1, $2, $3, now() + make_interval(secs => $4))
    returning id::text, to_char(expires_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')";
const LEASE: &str = "select id::text, profile, run_id, agent,
        to_char(created_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
        to_char(expires_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
        (expires_at > now())
    from llk_leases where id = $1::uuid";
const RENEW: &str = "update llk_leases set expires_at = now() + make_interval(secs => $2)
    where id = $1::uuid and expires_at > now()
    returning to_char(expires_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')";
const RELEASE: &str = "delete from llk_leases where id = $1::uuid returning profile";
const SET_CAPACITY: &str = "update llk_profiles set capacity = $1, draining = $2 where name = $3";

/// A lease id is a uuid, and is checked before it reaches the database so a malformed one is
/// refused as a parameter rather than read as an unreachable store.
pub fn is_lease_id(text: &str) -> bool {
    let wanted = [8, 4, 4, 4, 12];
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == wanted.len()
        && groups.iter().zip(wanted).all(|(group, width)| {
            group.len() == width && group.chars().all(|c| c.is_ascii_hexdigit())
        })
}

/// A ttl, refused when it is outside what a lease may be.
pub fn ttl(asked: Option<i64>) -> Result<i64, Value> {
    let ttl = asked.unwrap_or(DEFAULT_TTL);
    if !(TTL_MIN..=TTL_MAX).contains(&ttl) {
        return Err(json!({
            "refused": "ttl_out_of_range",
            "detail": format!("ttl is {TTL_MIN}..{TTL_MAX} seconds"),
        }));
    }
    Ok(ttl)
}

fn unreachable(failure: crate::failure::Failure) -> Value {
    json!({"refused": "store_unreachable", "detail": failure.to_string()})
}

/// Seed the capacities from the tool's arguments, once: a profile that is already there keeps the
/// capacity the store holds, so the database is the authority after the first run.
pub async fn seed(store: &Store, client: &Client, profiles: &Value) -> Result<usize, String> {
    let Some(profiles) = profiles.as_object() else {
        return Ok(0);
    };
    let pool = store
        .pool(client)
        .await
        .map_err(|failure| failure.to_string())?;
    let mut seeded = 0;
    for (name, spec) in profiles {
        let capacity = spec
            .get("capacity")
            .and_then(Value::as_i64)
            .unwrap_or(1)
            .max(1);
        let draining = spec.get("draining").and_then(Value::as_bool).unwrap_or(false);
        let done = sqlx::query(SEED)
            .bind(name)
            .bind(capacity as i32)
            .bind(draining)
            .execute(pool)
            .await
            .map_err(|error| error.to_string())?;
        seeded += done.rows_affected() as usize;
    }
    Ok(seeded)
}

/// Every profile: capacity, live leases, draining. Swept first, so a reader is never shown a slot
/// held by a lapsed lease.
pub async fn board(store: &Store, client: &Client) -> Value {
    let pool = match store.pool(client).await {
        Ok(pool) => pool,
        Err(failure) => return unreachable(failure),
    };
    if let Err(error) = sqlx::query(SWEEP).execute(pool).await {
        return unreachable(crate::failure::Failure::Store(error.to_string()));
    }
    let rows: Result<Vec<(String, i32, bool, i64)>, _> = sqlx::query_as(BOARD).fetch_all(pool).await;
    match rows {
        Ok(rows) => {
            let mut profiles = Map::new();
            for (name, capacity, draining, live) in rows {
                profiles.insert(
                    name,
                    json!({"capacity": capacity, "draining": draining, "active_leases": live}),
                );
            }
            json!({"profiles": profiles})
        }
        Err(error) => unreachable(crate::failure::Failure::Store(error.to_string())),
    }
}

/// The live capacity of one profile, for the board that reads leases.
pub async fn live(store: &Store, client: &Client, profile: &str) -> Option<Value> {
    let pool = store.pool(client).await.ok()?;
    let row: Option<(i32, bool, i64)> = sqlx::query_as(
        "select p.capacity, p.draining,
                (select count(*) from llk_leases l where l.profile = p.name and l.expires_at > now())
            from llk_profiles p where p.name = $1",
    )
    .bind(profile)
    .fetch_optional(pool)
    .await
    .ok()?;
    row.map(|(capacity, draining, live)| {
        json!({"capacity": capacity, "draining": draining, "active_leases": live})
    })
}

/// Take one slot on a profile until T. Admission is counted inside one transaction with an
/// advisory lock on the profile, so two callers cannot both take the last slot.
pub async fn acquire(
    store: &Store,
    client: &Client,
    profile: &str,
    run_id: Option<&str>,
    agent: Option<&str>,
    asked: Option<i64>,
) -> Value {
    let ttl = match ttl(asked) {
        Ok(ttl) => ttl,
        Err(refusal) => return refusal,
    };
    let pool = match store.pool(client).await {
        Ok(pool) => pool,
        Err(failure) => return unreachable(failure),
    };
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(error) => return unreachable(crate::failure::Failure::Store(error.to_string())),
    };
    match take(&mut transaction, profile, run_id, agent, ttl).await {
        Ok(answer) => {
            // A refusal wrote nothing, so dropping the transaction is the whole rollback; a lease
            // is committed before it is answered.
            if answer.get("lease_id").is_some() {
                if let Err(error) = transaction.commit().await {
                    return unreachable(crate::failure::Failure::Store(error.to_string()));
                }
            }
            answer
        }
        Err(failure) => unreachable(failure),
    }
}

/// The admission itself, inside the caller's transaction: lock, read the profile, count live
/// leases, insert. An answer carrying `refused` leaves the transaction to be dropped, which rolls
/// it back; nothing was written anyway.
async fn take(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    profile: &str,
    run_id: Option<&str>,
    agent: Option<&str>,
    ttl: i64,
) -> Result<Value, crate::failure::Failure> {
    sqlx::query(LOCK)
        .bind(profile)
        .execute(&mut **transaction)
        .await?;
    let row: Option<(i32, bool)> = sqlx::query_as(PROFILE)
        .bind(profile)
        .fetch_optional(&mut **transaction)
        .await?;
    let Some((capacity, draining)) = row else {
        return Ok(json!({"refused": "unknown_profile", "profile": profile}));
    };
    if draining {
        return Ok(json!({"refused": "draining", "profile": profile}));
    }
    let (used,): (i64,) = sqlx::query_as(LIVE)
        .bind(profile)
        .fetch_one(&mut **transaction)
        .await?;
    if used >= capacity as i64 {
        return Ok(json!({
            "refused": "at_capacity", "profile": profile,
            "capacity": capacity, "active_leases": used,
        }));
    }
    let (lease_id, expires_at): (String, String) = sqlx::query_as(TAKE)
        .bind(profile)
        .bind(run_id)
        .bind(agent)
        .bind(ttl as f64)
        .fetch_one(&mut **transaction)
        .await?;
    Ok(json!({
        "lease_id": lease_id, "profile": profile,
        "expires_at": expires_at, "ttl_seconds": ttl,
    }))
}

/// One lease, and whether it is still live.
pub async fn get(store: &Store, client: &Client, lease_id: &str) -> Value {
    if !is_lease_id(lease_id) {
        return json!({"refused": "invalid_lease_id", "lease_id": lease_id});
    }
    let pool = match store.pool(client).await {
        Ok(pool) => pool,
        Err(failure) => return unreachable(failure),
    };
    let row: Option<(String, String, Option<String>, Option<String>, String, String, bool)> =
        match sqlx::query_as(LEASE).bind(lease_id).fetch_optional(pool).await {
            Ok(row) => row,
            Err(error) => return unreachable(crate::failure::Failure::Store(error.to_string())),
        };
    match row {
        Some((id, profile, run_id, agent, created_at, expires_at, live)) => json!({
            "lease_id": id, "profile": profile, "run_id": run_id, "agent": agent,
            "created_at": created_at, "expires_at": expires_at, "live": live,
        }),
        None => json!({"refused": "unknown_lease", "lease_id": lease_id}),
    }
}

/// Push a live lease's expiry out. A lease that has lapsed is not renewed: it is gone, and the
/// caller reads `no_live_lease` rather than a slot it no longer holds.
pub async fn renew(store: &Store, client: &Client, lease_id: &str, asked: Option<i64>) -> Value {
    if !is_lease_id(lease_id) {
        return json!({"refused": "invalid_lease_id", "lease_id": lease_id});
    }
    let ttl = match ttl(asked) {
        Ok(ttl) => ttl,
        Err(refusal) => return refusal,
    };
    let pool = match store.pool(client).await {
        Ok(pool) => pool,
        Err(failure) => return unreachable(failure),
    };
    let row: Result<Option<(String,)>, _> = sqlx::query_as(RENEW)
        .bind(lease_id)
        .bind(ttl as f64)
        .fetch_optional(pool)
        .await;
    match row {
        Ok(Some((expires_at,))) => json!({
            "lease_id": lease_id, "expires_at": expires_at, "ttl_seconds": ttl,
        }),
        Ok(None) => json!({"refused": "no_live_lease", "lease_id": lease_id}),
        Err(error) => unreachable(crate::failure::Failure::Store(error.to_string())),
    }
}

/// Give a slot back early.
pub async fn release(store: &Store, client: &Client, lease_id: &str) -> Value {
    if !is_lease_id(lease_id) {
        return json!({"refused": "invalid_lease_id", "lease_id": lease_id});
    }
    let pool = match store.pool(client).await {
        Ok(pool) => pool,
        Err(failure) => return unreachable(failure),
    };
    let row: Result<Option<(String,)>, _> = sqlx::query_as(RELEASE)
        .bind(lease_id)
        .fetch_optional(pool)
        .await;
    match row {
        Ok(Some((profile,))) => json!({"released": lease_id, "profile": profile}),
        Ok(None) => json!({"refused": "unknown_lease", "lease_id": lease_id}),
        Err(error) => unreachable(crate::failure::Failure::Store(error.to_string())),
    }
}

/// Change a profile's capacity, or drain it — or both. Refused below one, because a profile with
/// no slot is a profile nobody may use, which is what draining is for and says so.
pub async fn set_capacity(
    store: &Store,
    client: &Client,
    profile: &str,
    capacity: Option<i64>,
    draining: Option<bool>,
) -> Value {
    let pool = match store.pool(client).await {
        Ok(pool) => pool,
        Err(failure) => return unreachable(failure),
    };
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(error) => return unreachable(crate::failure::Failure::Store(error.to_string())),
    };
    let answer = match change(&mut transaction, profile, capacity, draining).await {
        Ok(answer) => answer,
        Err(failure) => return unreachable(failure),
    };
    if let Err(error) = transaction.commit().await {
        return unreachable(crate::failure::Failure::Store(error.to_string()));
    }
    answer
}

async fn change(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    profile: &str,
    capacity: Option<i64>,
    draining: Option<bool>,
) -> Result<Value, crate::failure::Failure> {
    sqlx::query(LOCK)
        .bind(profile)
        .execute(&mut **transaction)
        .await?;
    let row: Option<(i32, bool)> = sqlx::query_as(PROFILE)
        .bind(profile)
        .fetch_optional(&mut **transaction)
        .await?;
    let Some((was_capacity, was_draining)) = row else {
        return Ok(json!({"refused": "unknown_profile", "profile": profile}));
    };
    let capacity = capacity.map_or(was_capacity as i64, |capacity| capacity);
    if capacity < 1 {
        return Ok(json!({"refused": "capacity_below_one", "profile": profile}));
    }
    let draining = draining.unwrap_or(was_draining);
    sqlx::query(SET_CAPACITY)
        .bind(capacity as i32)
        .bind(draining)
        .bind(profile)
        .execute(&mut **transaction)
        .await?;
    let (live,): (i64,) = sqlx::query_as(LIVE)
        .bind(profile)
        .fetch_one(&mut **transaction)
        .await?;
    Ok(json!({
        "profile": profile, "capacity": capacity, "draining": draining, "active_leases": live,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ttl_outside_the_bounds_is_refused_rather_than_clamped() {
        assert_eq!(ttl(None).unwrap(), DEFAULT_TTL);
        assert_eq!(ttl(Some(1)).unwrap(), 1);
        assert_eq!(ttl(Some(TTL_MAX)).unwrap(), TTL_MAX);
        for bad in [0, -1, TTL_MAX + 1] {
            let why = ttl(Some(bad)).unwrap_err();
            assert_eq!(why["refused"], "ttl_out_of_range", "{bad}: {why}");
        }
    }

    #[test]
    fn a_lease_id_is_a_uuid_before_it_reaches_the_database() {
        assert!(is_lease_id("a24163e7-85ef-4fd0-a84d-6a8c9b99dc3b"));
        for bad in ["", "a24163e7", "a24163e7-85ef-4fd0-a84d", "zzzzzzzz-85ef-4fd0-a84d-6a8c9b99dc3b"] {
            assert!(!is_lease_id(bad), "{bad}");
        }
    }

    /// The refusal vocabulary is the interface: a caller that branches on `at_capacity` must not
    /// have to learn a second word for it.
    #[test]
    fn the_refusals_are_the_ones_callers_branch_on() {
        let refused = ["unknown_profile", "draining", "at_capacity", "unknown_lease",
            "no_live_lease", "invalid_lease_id", "capacity_below_one", "store_unreachable",
            "ttl_out_of_range"];
        assert_eq!(refused.len(), 9);
        assert_eq!(ttl(Some(0)).unwrap_err()["refused"], refused[8]);
    }
}
