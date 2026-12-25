use crate::commands::deny;
use crate::constants::{AUTO_PURGE_MAX_SECONDS, AUTO_PURGE_MIN_SECONDS, MAX_AUTO_PURGES_PER_GUILD};
use crate::handlers::purge::{PurgeFilter, PurgeType};
use crate::handlers::shared;
use crate::{Context, Error, db};
use chrono::Utc;
use poise::ChoiceParameter;
use poise::serenity_prelude as serenity;
use tracing::info;

/// Delete messages in a channel on a schedule
#[poise::command(
    slash_command,
    prefix_command,
    subcommands("add", "list", "remove"),
    subcommand_required,
    guild_only,
    required_permissions = "MANAGE_MESSAGES"
)]
pub async fn autopurge(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Purge a channel on a schedule (replaces its existing schedule)
#[poise::command(
    slash_command,
    prefix_command,
    guild_only,
    required_permissions = "MANAGE_MESSAGES"
)]
pub async fn add(
    ctx: Context<'_>,
    #[description = "Channel to purge"] channel: serenity::GuildChannel,
    #[description = "How often to purge (e.g. 30m, 6h, 1d)"] interval: String,
    #[description = "Only delete this type of message"]
    #[rename = "type"]
    kind: Option<PurgeType>,
) -> Result<(), Error> {
    let guild_id = ctx
        .guild_id()
        .ok_or("This command can only be used in a server.")?;
    let pool = &ctx.data().pool;
    let guild_id_str = guild_id.to_string();
    let channel_id_str = channel.id.to_string();

    let Some(seconds) = shared::parse_duration_secs(&interval) else {
        return deny(
            ctx,
            "Invalid interval. Use a number of minutes or units like `30m`, `6h`, `1d`.",
        )
        .await;
    };

    if !(AUTO_PURGE_MIN_SECONDS..=AUTO_PURGE_MAX_SECONDS).contains(&seconds) {
        return deny(
            ctx,
            &format!(
                "Interval must be between {} and {}.",
                shared::format_duration_secs(AUTO_PURGE_MIN_SECONDS),
                shared::format_duration_secs(AUTO_PURGE_MAX_SECONDS)
            ),
        )
        .await;
    }

    if let Some(problem) = channel_access_problem(ctx, guild_id, &channel, true).await? {
        return deny(ctx, problem).await;
    }

    let existing = db::list_auto_purges(pool, &guild_id_str).await?;
    let replacing = existing.iter().any(|p| p.channel_id == channel_id_str);
    if !replacing && existing.len() >= MAX_AUTO_PURGES_PER_GUILD {
        return deny(
            ctx,
            &format!(
                "This server already has {} auto purges. Remove one first with `autopurge remove`.",
                MAX_AUTO_PURGES_PER_GUILD
            ),
        )
        .await;
    }

    let kind_name = kind.map(|k| k.name());
    let next_run = Utc::now().timestamp() + seconds as i64;
    db::upsert_auto_purge(
        pool,
        &guild_id_str,
        &channel_id_str,
        seconds as i64,
        kind_name,
        next_run,
    )
    .await?;

    info!(
        "AUTOPURGE set by {} on channel {} every {}s. Type: {}",
        ctx.author().name,
        channel.id,
        seconds,
        kind_name.unwrap_or("all")
    );

    let type_label = kind_name
        .map(|name| format!(" ({} only)", name))
        .unwrap_or_default();
    ctx.say(format!(
        "**Auto purge** set for <#{}> every {}{}.\nFirst run <t:{}:R>. {}",
        channel.id,
        shared::format_duration_secs(seconds),
        type_label,
        next_run,
        PurgeFilter::default().skipped_note()
    ))
    .await?;

    Ok(())
}

/// List this server's auto purges
#[poise::command(
    slash_command,
    prefix_command,
    guild_only,
    required_permissions = "MANAGE_MESSAGES"
)]
pub async fn list(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx
        .guild_id()
        .ok_or("This command can only be used in a server.")?;
    let purges = db::list_auto_purges(&ctx.data().pool, &guild_id.to_string()).await?;
    if purges.is_empty() {
        return deny(ctx, "This server has no auto purges.").await;
    }

    let mut lines = vec!["**Auto purges:**".to_string()];
    for purge in purges {
        let type_label = purge
            .purge_type
            .map(|t| format!(" ({} only)", t))
            .unwrap_or_default();
        lines.push(format!(
            "<#{}> every {}{}, next run <t:{}:R>",
            purge.channel_id,
            shared::format_duration_secs(purge.interval_seconds as u64),
            type_label,
            purge.next_run
        ));
    }

    ctx.send(
        poise::CreateReply::default()
            .content(lines.join("\n"))
            .ephemeral(true),
    )
    .await?;

    Ok(())
}

/// Stop purging a channel on a schedule
#[poise::command(
    slash_command,
    prefix_command,
    guild_only,
    required_permissions = "MANAGE_MESSAGES"
)]
pub async fn remove(
    ctx: Context<'_>,
    #[description = "Channel to stop purging"] channel: serenity::GuildChannel,
) -> Result<(), Error> {
    let guild_id = ctx
        .guild_id()
        .ok_or("This command can only be used in a server.")?;
    if let Some(problem) = channel_access_problem(ctx, guild_id, &channel, false).await? {
        return deny(ctx, problem).await;
    }

    let deleted = db::delete_auto_purge(
        &ctx.data().pool,
        &guild_id.to_string(),
        &channel.id.to_string(),
    )
    .await?;

    if !deleted {
        return deny(
            ctx,
            &format!("<#{}> doesn't have an auto purge.", channel.id),
        )
        .await;
    }

    info!(
        "AUTOPURGE removed by {} from channel {}",
        ctx.author().name,
        channel.id
    );
    ctx.say(format!("**Auto purge** removed from <#{}>.", channel.id))
        .await?;

    Ok(())
}

async fn channel_access_problem(
    ctx: Context<'_>,
    guild_id: serenity::GuildId,
    channel: &serenity::GuildChannel,
    check_bot: bool,
) -> Result<Option<&'static str>, Error> {
    if channel.base.guild_id != guild_id {
        return Ok(Some("That channel isn't in this server."));
    }

    let needed = serenity::Permissions::VIEW_CHANNEL | serenity::Permissions::MANAGE_MESSAGES;
    let (author_member, bot_member) = tokio::join!(guild_id.member(ctx, ctx.author().id), async {
        if check_bot {
            Some(guild_id.member(ctx, ctx.framework().bot_id()).await)
        } else {
            None
        }
    });
    let author_member = author_member?;
    let bot_member = bot_member.transpose()?;

    let Some(guild) = ctx.cache().guild(guild_id) else {
        return Ok(Some("I couldn't check permissions in that channel."));
    };
    if !guild
        .user_permissions_in(channel, &author_member)
        .contains(needed)
    {
        return Ok(Some("You need Manage Messages in that channel."));
    }
    if bot_member.is_some_and(|bot| {
        !guild
            .user_permissions_in(channel, &bot)
            .contains(needed | serenity::Permissions::READ_MESSAGE_HISTORY)
    }) {
        return Ok(Some(
            "I need View Channel, Read Message History, and Manage Messages in that channel.",
        ));
    }

    Ok(None)
}
