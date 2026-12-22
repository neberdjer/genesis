use crate::commands::deny;
use crate::constants::{BULK_DELETE_MAX, BULK_DELETE_MAX_AGE_SECONDS, PURGE_SCAN_LIMIT};
use crate::handlers::shared;
use crate::{Context, Error};
use poise::serenity_prelude as serenity;
use tracing::info;

const SKIPPED_NOTE: &str = "Pinned messages and messages older than 14 days are skipped.";

/// Bulk delete recent messages in this channel, optionally from one user
#[poise::command(
    slash_command,
    prefix_command,
    guild_only,
    required_permissions = "MANAGE_MESSAGES",
    required_bot_permissions = "MANAGE_MESSAGES"
)]
pub async fn purge(
    ctx: Context<'_>,
    #[description = "Number of messages to delete (1-100)"]
    #[min = 1]
    #[max = 100]
    amount: u8,
    #[description = "Only delete messages from this user"] user: Option<serenity::User>,
    #[description = "Reason for purge"] reason: Option<String>,
) -> Result<(), Error> {
    if !(1..=BULK_DELETE_MAX as u8).contains(&amount) {
        return deny(ctx, "Amount must be between 1 and 100.").await;
    }

    ctx.defer_ephemeral().await?;

    let channel = ctx.channel_id();
    let purge_reason = reason.as_deref().unwrap_or("No reason provided");
    let cutoff = serenity::Timestamp::now().unix_timestamp() - BULK_DELETE_MAX_AGE_SECONDS;
    let target = amount as usize;

    let mut before = match ctx {
        poise::Context::Prefix(pctx) => Some(pctx.msg.id),
        _ => None,
    };
    let mut ids: Vec<serenity::MessageId> = Vec::with_capacity(target);

    'scan: for _ in 0..PURGE_SCAN_LIMIT / BULK_DELETE_MAX {
        let mut request = serenity::GetMessages::new().limit(BULK_DELETE_MAX as u8);
        if let Some(id) = before {
            request = request.before(id);
        }

        let batch = match channel.messages(ctx.serenity_context(), request).await {
            Ok(batch) => batch,
            Err(e) => {
                tracing::warn!("Failed to fetch messages for purge in {}: {}", channel, e);
                return deny(ctx, "I couldn't read the messages in this channel.").await;
            }
        };

        let done = batch.len() < BULK_DELETE_MAX;
        before = batch.last().map(|m| m.id);

        for message in batch {
            if message.id.created_at().unix_timestamp() <= cutoff {
                break 'scan;
            }
            if message.pinned() || user.as_ref().is_some_and(|u| u.id != message.author.id) {
                continue;
            }
            ids.push(message.id);
            if ids.len() >= target {
                break 'scan;
            }
        }

        if done {
            break;
        }
    }

    let tag = user.as_ref().map(|u| u.tag());
    let from = tag
        .as_ref()
        .map(|t| format!(" from **{}**", shared::escape_markdown(t)))
        .unwrap_or_default();

    if ids.is_empty() {
        return deny(
            ctx,
            &format!("No messages{} to delete. {}", from, SKIPPED_NOTE),
        )
        .await;
    }

    if let Err(e) = channel
        .delete_messages(ctx.http(), &ids, Some(purge_reason))
        .await
    {
        tracing::warn!("Failed to purge messages in {}: {}", channel, e);
        return deny(ctx, "Failed to delete messages.").await;
    }

    info!(
        "PURGE performed by {} in channel {}. Deleted: {}. User: {}. Reason: {}",
        ctx.author().name,
        channel,
        ids.len(),
        tag.as_deref().unwrap_or("any"),
        purge_reason
    );

    let message_word = if ids.len() == 1 {
        "message"
    } else {
        "messages"
    };
    let mut response = format!(
        "**Deleted** {} {}{}.\n**Reason:** {}",
        ids.len(),
        message_word,
        from,
        purge_reason
    );
    if ids.len() < target {
        response.push('\n');
        response.push_str(SKIPPED_NOTE);
    }

    ctx.say(response).await?;
    Ok(())
}
