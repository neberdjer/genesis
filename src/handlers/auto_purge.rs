use super::purge::{PurgeError, PurgeFilter, PurgeType, collect_and_delete};
use crate::constants::{AUTO_PURGE_POLL_SECONDS, PURGE_SCAN_LIMIT};
use crate::{Data, db};
use chrono::Utc;
use poise::ChoiceParameter;
use poise::serenity_prelude as serenity;
use std::time::Duration;
use tracing::{info, warn};

pub async fn auto_purge_poller(ctx: serenity::Context) {
    let data = ctx.data::<Data>();
    let mut interval = tokio::time::interval(Duration::from_secs(AUTO_PURGE_POLL_SECONDS));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        let due = match db::claim_due_auto_purges(&data.pool, Utc::now().timestamp()).await {
            Ok(due) => due,
            Err(e) => {
                warn!("Failed to fetch due auto purges: {}", e);
                continue;
            }
        };

        for purge in due {
            tokio::spawn(run_auto_purge(ctx.clone(), purge));
        }
    }
}

async fn run_auto_purge(ctx: serenity::Context, purge: db::AutoPurge) {
    let Ok(channel_id) = purge.channel_id.parse::<u64>() else {
        warn!("Auto purge {} has an invalid channel id", purge.id);
        return;
    };
    let channel = serenity::GenericChannelId::new(channel_id);
    let filter = PurgeFilter {
        limit: PURGE_SCAN_LIMIT,
        kind: purge.purge_type.as_deref().and_then(PurgeType::from_name),
        ..Default::default()
    };

    match collect_and_delete(&ctx.http, channel, &filter, "Auto purge").await {
        Ok(outcome) if outcome.deleted > 0 => {
            info!(
                "AUTOPURGE ran in channel {} (guild {}). Deleted: {}",
                channel, purge.guild_id, outcome.deleted
            );
        }
        Ok(_) => {}
        Err(PurgeError::Fetch(e) | PurgeError::Delete(e)) => {
            if is_unknown_channel(&e) {
                info!(
                    "Removing auto purge {} for deleted channel {}",
                    purge.id, channel
                );
                let pool = &ctx.data::<Data>().pool;
                if let Err(e) =
                    db::delete_auto_purge(pool, &purge.guild_id, &purge.channel_id).await
                {
                    warn!("Failed to remove auto purge {}: {}", purge.id, e);
                }
            } else {
                warn!(
                    "Auto purge {} failed in channel {}: {}",
                    purge.id, channel, e
                );
            }
        }
    }
}

fn is_unknown_channel(error: &serenity::Error) -> bool {
    use serenity::http::{HttpError, JsonErrorCode};
    matches!(
        error,
        serenity::Error::Http(HttpError::UnsuccessfulRequest(resp))
            if resp.error.code == JsonErrorCode::UnknownChannel
    )
}
