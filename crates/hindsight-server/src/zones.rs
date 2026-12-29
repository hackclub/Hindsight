//! The time zones Postgres knows.

use std::collections::HashSet;

use sqlx::PgPool;
use tokio::sync::OnceCell;

/// `pg_timezone_names`, read once: Postgres opens every zone file on its disk each time that
/// view is asked, which takes longer than most of the queries that need a zone.
static KNOWN: OnceCell<HashSet<String>> = OnceCell::const_new();

/// Whether Postgres knows the IANA zone `name`, spelled exactly as it spells it.
pub async fn known(pool: &PgPool, name: &str) -> sqlx::Result<bool> {
    let names = KNOWN
        .get_or_try_init(|| async {
            let names: Vec<String> = sqlx::query_scalar("SELECT name FROM pg_timezone_names")
                .fetch_all(pool)
                .await?;
            Ok::<_, sqlx::Error>(names.into_iter().collect())
        })
        .await?;
    Ok(names.contains(name))
}
