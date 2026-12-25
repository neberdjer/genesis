use crate::commands::deny;
use crate::constants::{BULK_DELETE_MAX, PURGE_SCAN_LIMIT};
use crate::handlers::purge::{PurgeError, PurgeFilter, PurgeType, collect_and_delete};
use crate::handlers::shared;
use crate::{Context, Error};
use poise::serenity_prelude as serenity;
use tracing::info;

/// Bulk delete messages in this channel, with optional filters
#[allow(clippy::too_many_arguments)]
#[poise::command(
    slash_command,
    prefix_command,
    guild_only,
    required_permissions = "MANAGE_MESSAGES",
    required_bot_permissions = "MANAGE_MESSAGES"
)]
pub async fn purge(
    ctx: Context<'_>,
    #[description = "Number of messages to delete (1-100, defaults to all since 'from')"]
    #[min = 1]
    #[max = 100]
    amount: Option<u8>,
    #[description = "Oldest message to delete (id or link)"] from: Option<String>,
    #[description = "Newest message to delete (id or link)"] to: Option<String>,
    #[description = "Only delete this type of message"]
    #[rename = "type"]
    kind: Option<PurgeType>,
    #[description = "Only delete messages from this user"] user: Option<serenity::User>,
    #[description = "Only delete messages containing this text"] contains: Option<String>,
    #[description = "Only delete messages newer than this (e.g. 30m, 2h, 1d)"] within: Option<
        String,
    >,
    #[description = "Also delete pinned messages"] pinned: Option<bool>,
    #[description = "Reason for purge"] reason: Option<String>,
) -> Result<(), Error> {
    if amount.is_some_and(|a| !(1..=BULK_DELETE_MAX as u8).contains(&a)) {
        return deny(ctx, "Amount must be between 1 and 100.").await;
    }

    let parse_bound = |input: Option<String>| match input {
        Some(text) => shared::parse_message_id(&text).map(Some).ok_or(()),
        None => Ok(None),
    };
    let (Ok(from), Ok(to)) = (parse_bound(from), parse_bound(to)) else {
        return deny(ctx, "That doesn't look like a message id or link.").await;
    };

    if let (Some(from), Some(to)) = (from, to)
        && from > to
    {
        return deny(
            ctx,
            "The 'from' message has to be older than the 'to' message.",
        )
        .await;
    }

    let within = match within {
        Some(input) => {
            let Some(secs) = shared::parse_duration_secs(&input) else {
                return deny(
                    ctx,
                    "Invalid duration. Use a number of minutes or units like `30m`, `2h`, `1d`.",
                )
                .await;
            };
            Some(secs as i64)
        }
        None => None,
    };

    let limit = match (amount, from) {
        (Some(a), _) => a as usize,
        (None, Some(_)) => PURGE_SCAN_LIMIT,
        (None, None) => {
            return deny(ctx, "Give an amount, a message to purge from, or both.").await;
        }
    };

    let filter = PurgeFilter {
        limit,
        from,
        before: to.map(|id| serenity::MessageId::new(id.get() + 1)),
        user: user.as_ref().map(|u| u.id),
        kind,
        contains: contains.map(|text| text.to_lowercase()),
        within,
        pinned: pinned.unwrap_or(false),
    };
    let label = user.as_ref().map(|u| u.tag().into_owned());

    run_purge(ctx, filter, label, reason.as_deref()).await
}

/// Delete this message and every message after it in the channel
#[poise::command(
    context_menu_command = "Purge from here",
    guild_only,
    required_permissions = "MANAGE_MESSAGES",
    required_bot_permissions = "MANAGE_MESSAGES"
)]
pub async fn purge_from_here(
    ctx: Context<'_>,
    #[description = "The oldest message to delete"] message: serenity::Message,
) -> Result<(), Error> {
    let filter = PurgeFilter {
        limit: PURGE_SCAN_LIMIT,
        from: Some(message.id),
        ..Default::default()
    };

    run_purge(ctx, filter, None, None).await
}

/// Delete this user's recent messages in the channel
#[poise::command(
    context_menu_command = "Purge messages",
    guild_only,
    required_permissions = "MANAGE_MESSAGES",
    required_bot_permissions = "MANAGE_MESSAGES"
)]
pub async fn purge_user(
    ctx: Context<'_>,
    #[description = "The user whose messages to delete"] user: serenity::User,
) -> Result<(), Error> {
    let filter = PurgeFilter {
        limit: BULK_DELETE_MAX,
        user: Some(user.id),
        ..Default::default()
    };

    run_purge(ctx, filter, Some(user.tag().into_owned()), None).await
}

async fn run_purge(
    ctx: Context<'_>,
    mut filter: PurgeFilter,
    label: Option<String>,
    reason: Option<&str>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;

    let channel = ctx.channel_id();
    let purge_reason = reason.unwrap_or("No reason provided");

    if let poise::Context::Prefix(pctx) = ctx {
        if let Err(e) = channel
            .delete_message(ctx.http(), pctx.msg.id, Some(purge_reason))
            .await
        {
            tracing::warn!("Failed to delete purge command message: {}", e);
        }
        filter.before.get_or_insert(pctx.msg.id);
    }

    let outcome = match collect_and_delete(ctx.http(), channel, &filter, purge_reason).await {
        Ok(outcome) => outcome,
        Err(PurgeError::Fetch(e)) => {
            tracing::warn!("Failed to fetch messages for purge in {}: {}", channel, e);
            return deny(ctx, "I couldn't read the messages in this channel.").await;
        }
        Err(PurgeError::Delete(e)) => {
            tracing::warn!("Failed to purge messages in {}: {}", channel, e);
            return deny(ctx, "Failed to delete messages.").await;
        }
    };

    let from_label = label
        .as_ref()
        .map(|t| format!(" from **{}**", shared::escape_markdown(t)))
        .unwrap_or_default();

    if outcome.matched == 0 {
        return deny(
            ctx,
            &format!(
                "No messages{} to delete. {}",
                from_label,
                filter.skipped_note()
            ),
        )
        .await;
    }

    info!(
        "PURGE performed by {} in channel {}. Deleted: {}. User: {}. Reason: {}",
        ctx.author().name,
        channel,
        outcome.deleted,
        label.as_deref().unwrap_or("any"),
        purge_reason
    );

    let message_word = if outcome.deleted == 1 {
        "message"
    } else {
        "messages"
    };
    let mut response = format!(
        "**Deleted** {} {}{}.\n**Reason:** {}",
        outcome.deleted, message_word, from_label, purge_reason
    );
    if outcome.deleted < outcome.matched {
        response.push_str("\nAn error stopped the purge before it finished.");
    } else if outcome.deleted < filter.limit {
        response.push('\n');
        response.push_str(filter.skipped_note());
    }

    ctx.say(response).await?;
    Ok(())
}
