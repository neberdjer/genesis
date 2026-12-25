use sqlx::{PgPool, Row, postgres::PgPoolOptions};
use std::fs;
use std::path::Path;
use std::time::Duration;
use tracing::{error, info, warn};

#[derive(Debug, Clone)]
pub struct ServerSettings {
    #[allow(dead_code)]
    pub guild_id: String,
    pub git_diffs_enabled: bool,
    pub git_compares_enabled: bool,
    pub git_links_enabled: bool,
    pub twitter_enabled: bool,
    pub tiktok_enabled: bool,
    pub instagram_enabled: bool,
    pub bsky_enabled: bool,
    pub streamable_enabled: bool,
    pub reply_cleanup_enabled: bool,
    pub report_channel_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WelcomeSettings {
    pub enabled: bool,
    pub channel_id: Option<String>,
    pub message: String,
    pub role_id: Option<String>,
}

pub struct GoodbyeSettings {
    pub enabled: bool,
    pub channel_id: Option<String>,
    pub message: String,
}

pub async fn connect(database_url: &str) -> Result<PgPool, sqlx::Error> {
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(30))
        .idle_timeout(Some(Duration::from_secs(600)))
        .max_lifetime(Some(Duration::from_secs(1800)))
        .connect(database_url)
        .await?;

    create_migrations_table(&pool).await?;
    run_migrations(&pool).await?;

    Ok(pool)
}

async fn create_migrations_table(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS schema_migrations (
            version TEXT PRIMARY KEY,
            applied_at TIMESTAMPTZ DEFAULT NOW()
        )
        "#,
    )
    .execute(pool)
    .await?;

    Ok(())
}

async fn run_migrations(pool: &PgPool) -> Result<(), sqlx::Error> {
    let migrations_dir = Path::new("migrations");

    if !migrations_dir.exists() {
        warn!("Migrations directory not found, skipping migrations");
        return Ok(());
    }

    let mut migration_files = Vec::new();

    match fs::read_dir(migrations_dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) == Some("sql")
                    && let Some(file_name) = path.file_name().and_then(|s| s.to_str())
                {
                    migration_files.push(file_name.to_string());
                }
            }
        }
        Err(e) => {
            error!("Failed to read migrations directory: {}", e);
            return Err(sqlx::Error::Io(std::io::Error::other(format!(
                "Failed to read migrations directory: {}",
                e
            ))));
        }
    }

    migration_files.sort();

    for migration_file in migration_files {
        let applied = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = $1)",
        )
        .bind(&migration_file)
        .fetch_one(pool)
        .await?;

        if applied {
            info!("Migration {} already applied, skipping", migration_file);
            continue;
        }

        let migration_path = migrations_dir.join(&migration_file);
        let migration_sql = match fs::read_to_string(&migration_path) {
            Ok(content) => content,
            Err(e) => {
                error!("Failed to read migration file {}: {}", migration_file, e);
                return Err(sqlx::Error::Io(e));
            }
        };

        info!("Running migration: {}", migration_file);

        let mut tx = pool.begin().await?;

        let statements: Vec<&str> = migration_sql
            .split(';')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();

        for statement in statements {
            if let Err(e) = sqlx::query(statement).execute(&mut *tx).await {
                error!("Failed to execute migration {}: {}", migration_file, e);
                return Err(e);
            }
        }

        sqlx::query("INSERT INTO schema_migrations (version) VALUES ($1)")
            .bind(&migration_file)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        info!("Successfully applied migration: {}", migration_file);
    }

    Ok(())
}

pub async fn get_server_settings(
    pool: &PgPool,
    guild_id: &str,
) -> Result<ServerSettings, sqlx::Error> {
    let result = sqlx::query(
        r#"
        SELECT guild_id, git_diffs_enabled, git_compares_enabled, git_links_enabled, twitter_enabled, tiktok_enabled, instagram_enabled, bsky_enabled, streamable_enabled, reply_cleanup_enabled, report_channel_id
        FROM server_settings
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id)
    .fetch_optional(pool)
    .await?;

    if let Some(row) = result {
        Ok(ServerSettings {
            guild_id: row.try_get("guild_id")?,
            git_diffs_enabled: row.try_get("git_diffs_enabled")?,
            git_compares_enabled: row.try_get("git_compares_enabled")?,
            git_links_enabled: row.try_get("git_links_enabled")?,
            twitter_enabled: row.try_get("twitter_enabled")?,
            tiktok_enabled: row.try_get("tiktok_enabled")?,
            instagram_enabled: row.try_get("instagram_enabled")?,
            bsky_enabled: row.try_get("bsky_enabled")?,
            streamable_enabled: row.try_get("streamable_enabled")?,
            reply_cleanup_enabled: row.try_get("reply_cleanup_enabled")?,
            report_channel_id: row.try_get("report_channel_id")?,
        })
    } else {
        Ok(ServerSettings {
            guild_id: guild_id.to_string(),
            git_diffs_enabled: true,
            git_compares_enabled: true,
            git_links_enabled: true,
            twitter_enabled: true,
            tiktok_enabled: true,
            instagram_enabled: true,
            bsky_enabled: true,
            streamable_enabled: true,
            reply_cleanup_enabled: false,
            report_channel_id: None,
        })
    }
}

pub async fn update_server_setting(
    pool: &PgPool,
    guild_id: &str,
    setting: &str,
    enabled: bool,
) -> Result<(), sqlx::Error> {
    let query = match setting {
        "git_diffs" => sqlx::query(
            r#"
                INSERT INTO server_settings (guild_id, git_diffs_enabled)
                VALUES ($1, $2)
                ON CONFLICT (guild_id)
                DO UPDATE SET git_diffs_enabled = $2, updated_at = NOW()
                "#,
        )
        .bind(guild_id)
        .bind(enabled),
        "git_compares" => sqlx::query(
            r#"
                INSERT INTO server_settings (guild_id, git_compares_enabled)
                VALUES ($1, $2)
                ON CONFLICT (guild_id)
                DO UPDATE SET git_compares_enabled = $2, updated_at = NOW()
                "#,
        )
        .bind(guild_id)
        .bind(enabled),
        "git_links" => sqlx::query(
            r#"
                INSERT INTO server_settings (guild_id, git_links_enabled)
                VALUES ($1, $2)
                ON CONFLICT (guild_id)
                DO UPDATE SET git_links_enabled = $2, updated_at = NOW()
                "#,
        )
        .bind(guild_id)
        .bind(enabled),
        "twitter" => sqlx::query(
            r#"
                INSERT INTO server_settings (guild_id, twitter_enabled)
                VALUES ($1, $2)
                ON CONFLICT (guild_id)
                DO UPDATE SET twitter_enabled = $2, updated_at = NOW()
                "#,
        )
        .bind(guild_id)
        .bind(enabled),
        "tiktok" => sqlx::query(
            r#"
                INSERT INTO server_settings (guild_id, tiktok_enabled)
                VALUES ($1, $2)
                ON CONFLICT (guild_id)
                DO UPDATE SET tiktok_enabled = $2, updated_at = NOW()
                "#,
        )
        .bind(guild_id)
        .bind(enabled),
        "instagram" => sqlx::query(
            r#"
                INSERT INTO server_settings (guild_id, instagram_enabled)
                VALUES ($1, $2)
                ON CONFLICT (guild_id)
                DO UPDATE SET instagram_enabled = $2, updated_at = NOW()
                "#,
        )
        .bind(guild_id)
        .bind(enabled),
        "bsky" => sqlx::query(
            r#"
                INSERT INTO server_settings (guild_id, bsky_enabled)
                VALUES ($1, $2)
                ON CONFLICT (guild_id)
                DO UPDATE SET bsky_enabled = $2, updated_at = NOW()
                "#,
        )
        .bind(guild_id)
        .bind(enabled),
        "streamable" => sqlx::query(
            r#"
                INSERT INTO server_settings (guild_id, streamable_enabled)
                VALUES ($1, $2)
                ON CONFLICT (guild_id)
                DO UPDATE SET streamable_enabled = $2, updated_at = NOW()
                "#,
        )
        .bind(guild_id)
        .bind(enabled),
        "reply_cleanup" => sqlx::query(
            r#"
                INSERT INTO server_settings (guild_id, reply_cleanup_enabled)
                VALUES ($1, $2)
                ON CONFLICT (guild_id)
                DO UPDATE SET reply_cleanup_enabled = $2, updated_at = NOW()
                "#,
        )
        .bind(guild_id)
        .bind(enabled),
        _ => return Err(sqlx::Error::RowNotFound),
    };

    query.execute(pool).await?;
    Ok(())
}

pub async fn get_bot_status(
    pool: &PgPool,
) -> Result<Option<(String, String, String)>, sqlx::Error> {
    let row = sqlx::query(
        r#"
        SELECT status_type, status_text, online_status
        FROM bot_status
        WHERE id = TRUE
        "#,
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|r| {
        (
            r.get::<String, _>("status_type"),
            r.get::<String, _>("status_text"),
            r.get::<String, _>("online_status"),
        )
    }))
}

pub async fn list_git_hosts(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>("SELECT domain FROM git_hosts ORDER BY domain")
        .fetch_all(pool)
        .await
}

pub async fn list_media_hosts(pool: &PgPool) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as::<_, (String, String)>("SELECT service, domain FROM media_hosts")
        .fetch_all(pool)
        .await
}

pub async fn record_command(pool: &PgPool, command: &str) {
    let result = sqlx::query(
        r#"
        INSERT INTO command_analytics (command, count)
        VALUES ($1, 1)
        ON CONFLICT (command)
        DO UPDATE SET count = command_analytics.count + 1, updated_at = NOW()
        "#,
    )
    .bind(command)
    .execute(pool)
    .await;
    if let Err(e) = result {
        warn!("Failed to record command analytics: {}", e);
    }
}

pub async fn record_embed(pool: &PgPool, service: &str, success: bool) {
    let result = sqlx::query(
        r#"
        INSERT INTO embed_analytics (service, success, count)
        VALUES ($1, $2, 1)
        ON CONFLICT (service, success)
        DO UPDATE SET count = embed_analytics.count + 1, updated_at = NOW()
        "#,
    )
    .bind(service)
    .bind(success)
    .execute(pool)
    .await;
    if let Err(e) = result {
        warn!("Failed to record embed analytics: {}", e);
    }
}

pub async fn is_command_enabled(pool: &PgPool, guild_id: Option<&str>, command: &str) -> bool {
    let mut scopes = vec![crate::constants::COMMAND_SCOPE_GLOBAL.to_string()];
    if let Some(g) = guild_id {
        scopes.push(g.to_string());
    }

    match sqlx::query_scalar::<_, bool>(
        "SELECT enabled FROM command_overrides WHERE command = $1 AND scope = ANY($2)",
    )
    .bind(command)
    .bind(&scopes)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows.into_iter().all(|enabled| enabled),
        Err(e) => {
            warn!("Failed to check command override for {}: {}", command, e);
            true
        }
    }
}

pub async fn set_command_override(
    pool: &PgPool,
    scope: &str,
    command: &str,
    enabled: bool,
) -> Result<(), sqlx::Error> {
    if enabled {
        sqlx::query("DELETE FROM command_overrides WHERE scope = $1 AND command = $2")
            .bind(scope)
            .bind(command)
            .execute(pool)
            .await?;
    } else {
        sqlx::query(
            r#"
            INSERT INTO command_overrides (scope, command, enabled, updated_at)
            VALUES ($1, $2, FALSE, NOW())
            ON CONFLICT (scope, command)
            DO UPDATE SET enabled = FALSE, updated_at = NOW()
            "#,
        )
        .bind(scope)
        .bind(command)
        .execute(pool)
        .await?;
    }
    Ok(())
}

pub async fn list_disabled_commands(
    pool: &PgPool,
    scope: &str,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        "SELECT command FROM command_overrides WHERE scope = $1 AND enabled = FALSE ORDER BY command",
    )
    .bind(scope)
    .fetch_all(pool)
    .await
}

pub async fn is_user_blacklisted(pool: &PgPool, user_id: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query_scalar::<_, bool>(
        r#"
        SELECT EXISTS(SELECT 1 FROM user_blacklist WHERE user_id = $1)
        "#,
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?;

    Ok(result)
}

pub async fn is_server_blacklisted(pool: &PgPool, guild_id: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query_scalar::<_, bool>(
        r#"
        SELECT EXISTS(SELECT 1 FROM server_blacklist WHERE guild_id = $1)
        "#,
    )
    .bind(guild_id)
    .fetch_one(pool)
    .await?;

    Ok(result)
}

pub async fn count_blacklisted_users(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM user_blacklist")
        .fetch_one(pool)
        .await
}

pub async fn count_blacklisted_servers(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM server_blacklist")
        .fetch_one(pool)
        .await
}

pub async fn count_configured_servers(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM server_settings")
        .fetch_one(pool)
        .await
}

pub async fn get_welcome_settings(
    pool: &PgPool,
    guild_id: &str,
) -> Result<WelcomeSettings, sqlx::Error> {
    let result = sqlx::query(
        r#"
        SELECT welcome_enabled, welcome_channel_id, welcome_message, welcome_role_id
        FROM server_settings
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id)
    .fetch_optional(pool)
    .await?;

    if let Some(row) = result {
        Ok(WelcomeSettings {
            enabled: row.try_get("welcome_enabled").unwrap_or(false),
            channel_id: row.try_get("welcome_channel_id").ok(),
            message: row
                .try_get("welcome_message")
                .unwrap_or_else(|_| "Welcome to {server_name}, {user}".to_string()),
            role_id: row.try_get("welcome_role_id").ok(),
        })
    } else {
        Ok(WelcomeSettings {
            enabled: false,
            channel_id: None,
            message: "Welcome to {server_name}, {user}".to_string(),
            role_id: None,
        })
    }
}

pub async fn set_welcome_enabled(
    pool: &PgPool,
    guild_id: &str,
    enabled: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO server_settings (guild_id, welcome_enabled)
        VALUES ($1, $2)
        ON CONFLICT (guild_id)
        DO UPDATE SET welcome_enabled = $2, updated_at = NOW()
        "#,
    )
    .bind(guild_id)
    .bind(enabled)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn set_welcome_channel(
    pool: &PgPool,
    guild_id: &str,
    channel_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO server_settings (guild_id, welcome_channel_id)
        VALUES ($1, $2)
        ON CONFLICT (guild_id)
        DO UPDATE SET welcome_channel_id = $2, updated_at = NOW()
        "#,
    )
    .bind(guild_id)
    .bind(channel_id)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn set_welcome_message(
    pool: &PgPool,
    guild_id: &str,
    message: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO server_settings (guild_id, welcome_message)
        VALUES ($1, $2)
        ON CONFLICT (guild_id)
        DO UPDATE SET welcome_message = $2, updated_at = NOW()
        "#,
    )
    .bind(guild_id)
    .bind(message)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn set_welcome_role(
    pool: &PgPool,
    guild_id: &str,
    role_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO server_settings (guild_id, welcome_role_id)
        VALUES ($1, $2)
        ON CONFLICT (guild_id)
        DO UPDATE SET welcome_role_id = $2, updated_at = NOW()
        "#,
    )
    .bind(guild_id)
    .bind(role_id)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn get_goodbye_settings(
    pool: &PgPool,
    guild_id: &str,
) -> Result<GoodbyeSettings, sqlx::Error> {
    let result = sqlx::query(
        r#"
        SELECT goodbye_enabled, goodbye_channel_id, goodbye_message
        FROM server_settings
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id)
    .fetch_optional(pool)
    .await?;

    const DEFAULT_MESSAGE: &str = "{username} has left {server_name}.";
    if let Some(row) = result {
        Ok(GoodbyeSettings {
            enabled: row.try_get("goodbye_enabled").unwrap_or(false),
            channel_id: row.try_get("goodbye_channel_id").ok(),
            message: row
                .try_get("goodbye_message")
                .unwrap_or_else(|_| DEFAULT_MESSAGE.to_string()),
        })
    } else {
        Ok(GoodbyeSettings {
            enabled: false,
            channel_id: None,
            message: DEFAULT_MESSAGE.to_string(),
        })
    }
}

pub async fn set_goodbye_enabled(
    pool: &PgPool,
    guild_id: &str,
    enabled: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO server_settings (guild_id, goodbye_enabled)
        VALUES ($1, $2)
        ON CONFLICT (guild_id)
        DO UPDATE SET goodbye_enabled = $2, updated_at = NOW()
        "#,
    )
    .bind(guild_id)
    .bind(enabled)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn set_goodbye_channel(
    pool: &PgPool,
    guild_id: &str,
    channel_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO server_settings (guild_id, goodbye_channel_id)
        VALUES ($1, $2)
        ON CONFLICT (guild_id)
        DO UPDATE SET goodbye_channel_id = $2, updated_at = NOW()
        "#,
    )
    .bind(guild_id)
    .bind(channel_id)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn set_goodbye_message(
    pool: &PgPool,
    guild_id: &str,
    message: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO server_settings (guild_id, goodbye_message)
        VALUES ($1, $2)
        ON CONFLICT (guild_id)
        DO UPDATE SET goodbye_message = $2, updated_at = NOW()
        "#,
    )
    .bind(guild_id)
    .bind(message)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn add_guild_blocked_domain(
    pool: &PgPool,
    guild_id: &str,
    domain: &str,
    blocked_by: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO guild_blocked_domains (guild_id, domain, blocked_by)
        VALUES ($1, $2, $3)
        ON CONFLICT (guild_id, domain) DO NOTHING
        "#,
    )
    .bind(guild_id)
    .bind(domain)
    .bind(blocked_by)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn remove_guild_blocked_domain(
    pool: &PgPool,
    guild_id: &str,
    domain: &str,
) -> Result<bool, sqlx::Error> {
    let result =
        sqlx::query("DELETE FROM guild_blocked_domains WHERE guild_id = $1 AND domain = $2")
            .bind(guild_id)
            .bind(domain)
            .execute(pool)
            .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn list_guild_blocked_domains(
    pool: &PgPool,
    guild_id: &str,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        "SELECT domain FROM guild_blocked_domains WHERE guild_id = $1 ORDER BY domain",
    )
    .bind(guild_id)
    .fetch_all(pool)
    .await
}

pub async fn fetch_blocked_domains(
    pool: &PgPool,
    guild_id: Option<&str>,
) -> Result<Vec<String>, sqlx::Error> {
    let rows = if let Some(guild_id) = guild_id {
        sqlx::query_scalar::<_, String>(
            r#"
            SELECT domain FROM global_blocked_domains
            UNION
            SELECT domain FROM guild_blocked_domains WHERE guild_id = $1
            "#,
        )
        .bind(guild_id)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_scalar::<_, String>("SELECT domain FROM global_blocked_domains")
            .fetch_all(pool)
            .await?
    };
    Ok(rows)
}

#[derive(Debug, sqlx::FromRow)]
pub struct Reminder {
    pub id: i32,
    pub user_id: String,
    pub channel_id: String,
    pub reminder: Option<String>,
    pub remind_at: i64,
    pub source_link: Option<String>,
}

pub async fn add_reminder(
    pool: &PgPool,
    user_id: &str,
    channel_id: &str,
    reminder: Option<&str>,
    remind_at: i64,
    source_link: Option<&str>,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar::<_, i32>(
        r#"
        INSERT INTO reminders (user_id, channel_id, reminder, remind_at, source_link)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING id
        "#,
    )
    .bind(user_id)
    .bind(channel_id)
    .bind(reminder)
    .bind(remind_at)
    .bind(source_link)
    .fetch_one(pool)
    .await
}

pub async fn count_reminders(pool: &PgPool, user_id: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM reminders WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(pool)
        .await
}

pub async fn list_reminders(pool: &PgPool, user_id: &str) -> Result<Vec<Reminder>, sqlx::Error> {
    sqlx::query_as::<_, Reminder>("SELECT * FROM reminders WHERE user_id = $1 ORDER BY remind_at")
        .bind(user_id)
        .fetch_all(pool)
        .await
}

pub async fn delete_user_reminder(
    pool: &PgPool,
    id: i32,
    user_id: &str,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM reminders WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn due_reminders(pool: &PgPool, now: i64) -> Result<Vec<Reminder>, sqlx::Error> {
    sqlx::query_as::<_, Reminder>(
        "SELECT * FROM reminders WHERE remind_at <= $1 ORDER BY remind_at",
    )
    .bind(now)
    .fetch_all(pool)
    .await
}

pub async fn delete_reminders(pool: &PgPool, ids: &[i32]) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM reminders WHERE id = ANY($1)")
        .bind(ids)
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(Debug, sqlx::FromRow)]
pub struct AutoPurge {
    pub id: i32,
    pub guild_id: String,
    pub channel_id: String,
    pub interval_seconds: i64,
    pub purge_type: Option<String>,
    pub next_run: i64,
}

pub async fn upsert_auto_purge(
    pool: &PgPool,
    guild_id: &str,
    channel_id: &str,
    interval_seconds: i64,
    purge_type: Option<&str>,
    next_run: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO auto_purges (guild_id, channel_id, interval_seconds, purge_type, next_run)
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (channel_id) DO UPDATE SET
            interval_seconds = EXCLUDED.interval_seconds,
            purge_type = EXCLUDED.purge_type,
            next_run = EXCLUDED.next_run
        "#,
    )
    .bind(guild_id)
    .bind(channel_id)
    .bind(interval_seconds)
    .bind(purge_type)
    .bind(next_run)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_auto_purges(
    pool: &PgPool,
    guild_id: &str,
) -> Result<Vec<AutoPurge>, sqlx::Error> {
    sqlx::query_as::<_, AutoPurge>(
        "SELECT * FROM auto_purges WHERE guild_id = $1 ORDER BY next_run",
    )
    .bind(guild_id)
    .fetch_all(pool)
    .await
}

pub async fn delete_auto_purge(
    pool: &PgPool,
    guild_id: &str,
    channel_id: &str,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM auto_purges WHERE guild_id = $1 AND channel_id = $2")
        .bind(guild_id)
        .bind(channel_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn claim_due_auto_purges(pool: &PgPool, now: i64) -> Result<Vec<AutoPurge>, sqlx::Error> {
    sqlx::query_as::<_, AutoPurge>(
        r#"
        UPDATE auto_purges SET next_run = $1 + interval_seconds
        WHERE next_run <= $1
        RETURNING id, guild_id, channel_id, interval_seconds, purge_type, next_run
        "#,
    )
    .bind(now)
    .fetch_all(pool)
    .await
}

pub async fn get_meta(pool: &PgPool, key: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>("SELECT value FROM bot_meta WHERE key = $1")
        .bind(key)
        .fetch_optional(pool)
        .await
}

pub async fn set_meta(pool: &PgPool, key: &str, value: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO bot_meta (key, value)
        VALUES ($1, $2)
        ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value
        "#,
    )
    .bind(key)
    .bind(value)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete_meta(pool: &PgPool, key: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM bot_meta WHERE key = $1")
        .bind(key)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_report_channel(
    pool: &PgPool,
    guild_id: &str,
    channel_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO server_settings (guild_id, report_channel_id)
        VALUES ($1, $2)
        ON CONFLICT (guild_id)
        DO UPDATE SET report_channel_id = $2, updated_at = NOW()
        "#,
    )
    .bind(guild_id)
    .bind(channel_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn record_failure(
    pool: &PgPool,
    service: &str,
    code: &str,
    url: Option<&str>,
    guild_id: Option<&str>,
    detail: &str,
) {
    let result = sqlx::query(
        r#"
        WITH ins AS (
            INSERT INTO embed_failures (service, code, url, guild_id, detail)
            VALUES ($1, $2, $3, $4, $5)
        )
        DELETE FROM embed_failures WHERE created_at < NOW() - INTERVAL '30 days'
        "#,
    )
    .bind(service)
    .bind(code)
    .bind(url)
    .bind(guild_id)
    .bind(detail)
    .execute(pool)
    .await;
    if let Err(e) = result {
        warn!("Failed to record embed failure: {}", e);
    }
}

pub async fn is_user_opted_out(pool: &PgPool, user_id: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM user_optout WHERE user_id = $1)")
        .bind(user_id)
        .fetch_one(pool)
        .await
}

pub async fn set_user_opted_out(
    pool: &PgPool,
    user_id: &str,
    opted_out: bool,
) -> Result<(), sqlx::Error> {
    if opted_out {
        sqlx::query(
            "INSERT INTO user_optout (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING",
        )
        .bind(user_id)
        .execute(pool)
        .await?;
    } else {
        sqlx::query("DELETE FROM user_optout WHERE user_id = $1")
            .bind(user_id)
            .execute(pool)
            .await?;
    }
    Ok(())
}
