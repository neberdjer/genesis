use crate::constants::{BULK_DELETE_MAX, BULK_DELETE_MAX_AGE_SECONDS, PURGE_SCAN_LIMIT};
use poise::serenity_prelude as serenity;

const INVITE_MARKERS: &[&str] = &[
    "discord.gg/",
    "discord.com/invite/",
    "discordapp.com/invite/",
];

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum PurgeType {
    #[name = "bots"]
    Bots,
    #[name = "humans"]
    Humans,
    #[name = "links"]
    Links,
    #[name = "invites"]
    Invites,
    #[name = "embeds"]
    Embeds,
    #[name = "images"]
    Images,
    #[name = "attachments"]
    Attachments,
    #[name = "mentions"]
    Mentions,
    #[name = "text"]
    Text,
}

impl PurgeType {
    fn matches(self, message: &serenity::Message) -> bool {
        match self {
            Self::Bots => message.author.bot(),
            Self::Humans => !message.author.bot(),
            Self::Links => {
                let content = message.content.to_lowercase();
                content.contains("http://") || content.contains("https://")
            }
            Self::Invites => {
                let content = message.content.to_lowercase();
                INVITE_MARKERS.iter().any(|m| content.contains(m))
            }
            Self::Embeds => !message.embeds.is_empty(),
            Self::Images => {
                message.attachments.iter().any(|a| {
                    a.content_type
                        .as_deref()
                        .is_some_and(|t| t.starts_with("image/"))
                }) || message
                    .embeds
                    .iter()
                    .any(|e| e.image.is_some() || e.thumbnail.is_some())
            }
            Self::Attachments => !message.attachments.is_empty(),
            Self::Mentions => {
                message.mention_everyone()
                    || !message.mentions.is_empty()
                    || !message.mention_roles.is_empty()
            }
            Self::Text => {
                !message.content.is_empty()
                    && message.attachments.is_empty()
                    && message.embeds.is_empty()
            }
        }
    }
}

#[derive(Default)]
pub struct PurgeFilter {
    pub limit: usize,
    pub from: Option<serenity::MessageId>,
    pub before: Option<serenity::MessageId>,
    pub user: Option<serenity::UserId>,
    pub kind: Option<PurgeType>,
    pub contains: Option<String>,
    pub within: Option<i64>,
    pub pinned: bool,
}

impl PurgeFilter {
    fn matches(&self, message: &serenity::Message) -> bool {
        (self.pinned || !message.pinned())
            && self.user.is_none_or(|id| id == message.author.id)
            && self.kind.is_none_or(|kind| kind.matches(message))
            && self
                .contains
                .as_ref()
                .is_none_or(|text| message.content.to_lowercase().contains(text))
    }

    pub fn skipped_note(&self) -> &'static str {
        if self.pinned {
            "Messages older than 14 days are skipped."
        } else {
            "Pinned messages and messages older than 14 days are skipped."
        }
    }
}

pub enum PurgeError {
    Fetch(serenity::Error),
    Delete(serenity::Error),
}

pub struct PurgeOutcome {
    pub matched: usize,
    pub deleted: usize,
}

pub async fn collect_and_delete(
    http: &serenity::Http,
    channel: serenity::GenericChannelId,
    filter: &PurgeFilter,
    reason: &str,
) -> Result<PurgeOutcome, PurgeError> {
    let now = serenity::Timestamp::now().unix_timestamp();
    let mut cutoff = now - BULK_DELETE_MAX_AGE_SECONDS;
    if let Some(within) = filter.within {
        cutoff = cutoff.max(now - within);
    }

    let mut before = filter.before;
    let mut ids: Vec<serenity::MessageId> = Vec::with_capacity(filter.limit);

    'scan: for _ in 0..PURGE_SCAN_LIMIT / BULK_DELETE_MAX {
        let mut request = serenity::GetMessages::new().limit(BULK_DELETE_MAX as u8);
        if let Some(id) = before {
            request = request.before(id);
        }

        let batch = channel
            .messages(http, request)
            .await
            .map_err(PurgeError::Fetch)?;

        let done = batch.len() < BULK_DELETE_MAX;
        before = batch.last().map(|m| m.id);

        for message in batch {
            if filter.from.is_some_and(|from| message.id < from)
                || message.id.created_at().unix_timestamp() <= cutoff
            {
                break 'scan;
            }
            if !filter.matches(&message) {
                continue;
            }
            ids.push(message.id);
            if ids.len() >= filter.limit {
                break 'scan;
            }
        }

        if done {
            break;
        }
    }

    let mut deleted = 0;
    for chunk in ids.chunks(BULK_DELETE_MAX) {
        if let Err(e) = channel.delete_messages(http, chunk, Some(reason)).await {
            if deleted == 0 {
                return Err(PurgeError::Delete(e));
            }
            tracing::warn!(
                "Purge in {} stopped after {} messages: {}",
                channel,
                deleted,
                e
            );
            break;
        }
        deleted += chunk.len();
    }

    Ok(PurgeOutcome {
        matched: ids.len(),
        deleted,
    })
}
