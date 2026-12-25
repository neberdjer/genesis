use crate::constants::{
    DISCORD_MAX_GALLERY_ITEMS, DISCORD_MAX_TEXT_CHARS, DISCORD_MAX_UPLOAD_BYTES,
    DISCORD_MESSAGE_LIMIT, EMBED_SUPPRESS_DELAY_MS, EMBED_SUPPRESS_RETRY_DELAY_MS,
    FAILED_EMBED_REACTION, FAILURE_DELETED, FAILURE_FETCH, FAILURE_NO_PERMS, FAILURE_NOT_TEXT,
    FAILURE_OUT_OF_RANGE, FAILURE_PROCESSING, FAILURE_RATE_LIMITED, FAILURE_SEND,
    FAILURE_TOO_LARGE, FAILURE_TOO_LONG, FAILURE_UNAVAILABLE, HANDLED_MESSAGE_TTL_SECONDS,
    MAX_FAILURE_DETAIL_CHARS, MAX_HANDLED_MESSAGE_ENTRIES, MAX_RATE_LIMIT_ENTRIES,
    MAX_REPORT_DEDUP_ENTRIES, META_REPORT_CHANNEL, RATE_LIMIT_SECONDS, REPORT_DEDUP_SECONDS,
    TRUNCATED_MESSAGE_LIMIT,
};
use crate::db;
use poise::serenity_prelude as serenity;
use sqlx::PgPool;
use std::collections::HashMap;
use std::io::Read as _;
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tracing::{debug, warn};

pub fn evict_for_insert<K: Clone + Eq + std::hash::Hash, V>(
    map: &mut HashMap<K, V>,
    max_entries: usize,
    ttl_seconds: u64,
    timestamp: impl Fn(&V) -> Instant,
) {
    if map.len() < max_entries {
        return;
    }
    map.retain(|_, v| timestamp(v).elapsed().as_secs() <= ttl_seconds);
    if map.len() >= max_entries
        && let Some(oldest_key) = map
            .iter()
            .min_by_key(|(_, v)| timestamp(v))
            .map(|(k, _)| k.clone())
    {
        map.remove(&oldest_key);
    }
}

static RATE_LIMITS: OnceLock<Mutex<HashMap<(serenity::UserId, &'static str), Instant>>> =
    OnceLock::new();

pub fn check_rate_limit(user_id: serenity::UserId, handler: &'static str) -> bool {
    let rate_limits = RATE_LIMITS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = match rate_limits.lock() {
        Ok(guard) => guard,
        Err(_) => return true,
    };

    let key = (user_id, handler);
    if let Some(last_time) = map.get(&key)
        && last_time.elapsed().as_secs() < RATE_LIMIT_SECONDS
    {
        return false;
    }

    evict_for_insert(&mut map, MAX_RATE_LIMIT_ENTRIES, RATE_LIMIT_SECONDS, |t| *t);
    map.insert(key, Instant::now());
    true
}

pub fn check_guild_rate_limit(
    rate_limits: &OnceLock<Mutex<HashMap<serenity::GuildId, Instant>>>,
    guild_id: serenity::GuildId,
    seconds: u64,
) -> bool {
    let rate_limits = rate_limits.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = match rate_limits.lock() {
        Ok(guard) => guard,
        Err(_) => return true,
    };

    if let Some(last) = map.get(&guild_id)
        && last.elapsed().as_secs() < seconds
    {
        return false;
    }

    evict_for_insert(&mut map, MAX_RATE_LIMIT_ENTRIES, seconds, |t| *t);
    map.insert(guild_id, Instant::now());
    true
}

async fn fire_flags_only_suppress(
    ctx: &serenity::Context,
    msg: &serenity::Message,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use serenity::http::{LightMethod, Request, Route};

    let request = Request::new(
        Route::ChannelMessage {
            channel_id: msg.channel_id,
            message_id: msg.id,
        },
        LightMethod::Patch,
    )
    .body(Some(br#"{"flags":4}"#.to_vec()));

    ctx.http.request(request).await?;
    Ok(())
}

pub async fn suppress_embeds(ctx: &serenity::Context, msg: &serenity::Message) {
    tokio::time::sleep(Duration::from_millis(EMBED_SUPPRESS_DELAY_MS)).await;

    if let Err(e) = fire_flags_only_suppress(ctx, msg).await {
        warn!(
            "Failed to suppress embed in channel {} (needs Manage Messages permission): {}",
            msg.channel_id, e
        );
        return;
    }

    tokio::time::sleep(Duration::from_millis(EMBED_SUPPRESS_RETRY_DELAY_MS)).await;
    let _ = fire_flags_only_suppress(ctx, msg).await;
}

pub async fn record_embed(ctx: &serenity::Context, service: &str, success: bool) {
    db::record_embed(&ctx.data::<crate::Data>().pool, service, success).await;
}

static CUSTOM_MEDIA_HOSTS: OnceLock<RwLock<HashMap<String, Vec<String>>>> = OnceLock::new();

fn custom_media_hosts() -> &'static RwLock<HashMap<String, Vec<String>>> {
    CUSTOM_MEDIA_HOSTS.get_or_init(|| RwLock::new(HashMap::new()))
}

pub async fn refresh_custom_media_hosts(pool: &PgPool) {
    match db::list_media_hosts(pool).await {
        Ok(rows) => {
            let mut map: HashMap<String, Vec<String>> = HashMap::new();
            for (service, domain) in rows {
                map.entry(service)
                    .or_default()
                    .push(domain.to_ascii_lowercase());
            }
            if let Ok(mut cache) = custom_media_hosts().write() {
                *cache = map;
            }
        }
        Err(e) => warn!("Failed to refresh custom media hosts: {}", e),
    }
}

pub fn host_under_domain(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

pub fn matches_host(url: &str, hosts: &[&str], service: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let Some(host) = extract_host(&lower) else {
        return false;
    };
    hosts.iter().any(|&d| host_under_domain(host, d)) || custom_host_matches(service, host)
}

pub fn custom_host_matches(service: &str, host: &str) -> bool {
    let Ok(cache) = custom_media_hosts().read() else {
        return false;
    };
    cache
        .get(service)
        .is_some_and(|domains| domains.iter().any(|d| host_under_domain(host, d)))
}

async fn react_failure(ctx: &serenity::Context, msg: &serenity::Message) {
    if let Err(e) = msg.react(&ctx.http, FAILED_EMBED_REACTION).await {
        debug!("Failed to add failure reaction: {}", e);
    }
}

fn service_display(service: &str) -> &str {
    match service {
        "twitter" => "Twitter",
        "instagram" => "Instagram",
        "tiktok" => "TikTok",
        "bsky" => "Bluesky",
        "streamable" => "Streamable",
        "git_links" | "git_diffs" => "git",
        other => other,
    }
}

pub fn failure_reason(service: &str, code: &str) -> String {
    let name = service_display(service);
    match code {
        FAILURE_FETCH => format!(
            "Couldn't load that {name} link. It may be deleted, private, or {name} may be having issues."
        ),
        FAILURE_NOT_TEXT => format!(
            "That {name} file looks like binary (a font, image, or similar), so there's nothing to show as a snippet."
        ),
        FAILURE_OUT_OF_RANGE => "Those line numbers are out of range for that file.".to_string(),
        FAILURE_DELETED => format!("That {name} link was deleted or removed."),
        FAILURE_PROCESSING => {
            format!("That {name} video is still processing. Try again in a moment.")
        }
        FAILURE_RATE_LIMITED => format!(
            "{name} is rate-limiting me right now (too many requests in a short time). Try again in a few minutes."
        ),
        FAILURE_UNAVAILABLE => format!(
            "That {name} post is private, age-restricted, or from a protected account, so I can't load it."
        ),
        FAILURE_TOO_LONG => {
            format!("That {name} result was too long to fit in a Discord message.")
        }
        FAILURE_TOO_LARGE => {
            format!("That {name} embed is too large for me to upload to Discord.")
        }
        FAILURE_NO_PERMS => {
            "I can't post here. I'm missing permission to send messages or attach files in this channel."
                .to_string()
        }
        _ => format!("Couldn't post that {name} embed here."),
    }
}

pub async fn notify_failure(
    ctx: &serenity::Context,
    msg: &serenity::Message,
    service: &str,
    code: &str,
) {
    let reply = serenity::CreateMessage::new()
        .content(failure_reason(service, code))
        .reference_message(msg)
        .allowed_mentions(serenity::CreateAllowedMentions::new().replied_user(false));
    if let Err(e) = msg.channel_id.send_message(&ctx.http, reply).await {
        debug!(
            "Failed to send failure notice in channel {}: {}",
            msg.channel_id, e
        );
        react_failure(ctx, msg).await;
    }
}

static HANDLED_MESSAGES: OnceLock<Mutex<HashMap<serenity::MessageId, Instant>>> = OnceLock::new();

fn handled_messages() -> &'static Mutex<HashMap<serenity::MessageId, Instant>> {
    HANDLED_MESSAGES.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn mark_message_handled(id: serenity::MessageId) {
    if let Ok(mut map) = handled_messages().lock() {
        evict_for_insert(
            &mut map,
            MAX_HANDLED_MESSAGE_ENTRIES,
            HANDLED_MESSAGE_TTL_SECONDS,
            |t| *t,
        );
        map.insert(id, Instant::now());
    }
}

pub fn was_message_handled(id: serenity::MessageId) -> bool {
    handled_messages().lock().is_ok_and(|map| {
        map.get(&id)
            .is_some_and(|t| t.elapsed().as_secs() < HANDLED_MESSAGE_TTL_SECONDS)
    })
}

static REPORT_DEDUP: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

fn should_report(scope: &str, service: &str, code: &str) -> bool {
    let dedup = REPORT_DEDUP.get_or_init(|| Mutex::new(HashMap::new()));
    let Ok(mut map) = dedup.lock() else {
        return false;
    };

    let key = format!("{}:{}:{}", scope, service, code);
    if let Some(last) = map.get(&key)
        && last.elapsed().as_secs() < REPORT_DEDUP_SECONDS
    {
        return false;
    }

    evict_for_insert(
        &mut map,
        MAX_REPORT_DEDUP_ENTRIES,
        REPORT_DEDUP_SECONDS,
        |t| *t,
    );
    map.insert(key, Instant::now());
    true
}

async fn send_report(ctx: &serenity::Context, channel: &str, content: &str) {
    let Ok(channel_id) = channel.parse::<u64>() else {
        return;
    };
    let message = serenity::CreateMessage::new()
        .content(content)
        .allowed_mentions(serenity::CreateAllowedMentions::new());
    if let Err(e) = serenity::GenericChannelId::new(channel_id)
        .send_message(&ctx.http, message)
        .await
    {
        warn!(
            "Failed to send failure report to channel {}: {}",
            channel_id, e
        );
    }
}

pub async fn report_global(ctx: &serenity::Context, content: &str) {
    let data = ctx.data::<crate::Data>();
    if let Ok(Some(channel)) = db::get_meta(&data.pool, META_REPORT_CHANNEL).await {
        send_report(ctx, &channel, content).await;
    }
}

pub fn report_failure(
    ctx: &serenity::Context,
    guild_id: Option<serenity::GuildId>,
    service: &str,
    code: &str,
    url: Option<&str>,
    detail: &str,
) {
    let ctx = ctx.clone();
    let guild_id = guild_id.map(|g| g.to_string());
    let service = service.to_string();
    let code = code.to_string();
    let url = url.map(str::to_string);
    let mut detail = detail.replace('\n', " ");
    detail.truncate(floor_char_boundary(&detail, MAX_FAILURE_DETAIL_CHARS));

    tokio::spawn(async move {
        let data = ctx.data::<crate::Data>();
        db::record_embed(&data.pool, &service, false).await;
        db::record_failure(
            &data.pool,
            &service,
            &code,
            url.as_deref(),
            guild_id.as_deref(),
            &detail,
        )
        .await;

        let guild_channel = match &guild_id {
            Some(gid) if should_report(gid, &service, &code) => {
                db::get_server_settings(&data.pool, gid)
                    .await
                    .ok()
                    .and_then(|s| s.report_channel_id)
            }
            _ => None,
        };
        let global_channel = if should_report("global", &service, &code) {
            db::get_meta(&data.pool, META_REPORT_CHANNEL)
                .await
                .ok()
                .flatten()
        } else {
            None
        };

        if guild_channel.is_none() && global_channel.is_none() {
            return;
        }

        let content = match &url {
            Some(url) => format!(
                "**{}** failed with `{}`\n<{}>\n-# {}",
                service, code, url, detail
            ),
            None => format!("**{}** failed with `{}`\n-# {}", service, code, detail),
        };

        for channel in [guild_channel, global_channel].into_iter().flatten() {
            send_report(&ctx, &channel, &content).await;
        }
    });
}

fn classify_send_error(err: &serenity::Error) -> &'static str {
    use serenity::http::{HttpError, JsonErrorCode};
    if let serenity::Error::Http(HttpError::UnsuccessfulRequest(resp)) = err {
        match resp.error.code {
            JsonErrorCode::MissingAccess | JsonErrorCode::LackPermissionsForAction => {
                return FAILURE_NO_PERMS;
            }
            JsonErrorCode::RequestEntityTooLarge | JsonErrorCode::FileTooLarge => {
                return FAILURE_TOO_LARGE;
            }
            _ => {}
        }
        match resp.status_code.as_u16() {
            403 => return FAILURE_NO_PERMS,
            413 => return FAILURE_TOO_LARGE,
            _ => {}
        }
    }
    FAILURE_SEND
}

pub async fn send_reply(
    ctx: &serenity::Context,
    msg: &serenity::Message,
    service: &str,
    reply: serenity::CreateMessage<'_>,
) -> Option<&'static str> {
    match msg.channel_id.send_message(&ctx.http, reply).await {
        Ok(sent) => {
            super::reply_watch::watch(msg.id, sent.id, msg.channel_id, msg.author.id);
            mark_message_handled(msg.id);
            record_embed(ctx, service, true).await;
            None
        }
        Err(e) => {
            warn!("Failed to send reply in channel {}: {}", msg.channel_id, e);
            let code = classify_send_error(&e);
            report_failure(ctx, msg.guild_id, service, code, None, &e.to_string());
            Some(code)
        }
    }
}

pub fn clean_media_url(url: &str) -> &str {
    let trimmed = url.trim_start_matches(|c: char| !c.is_alphanumeric());
    trimmed.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '/')
}

pub fn media_filename(prefix: &str, index: usize, url: &str, ext_override: Option<&str>) -> String {
    let lower = url.to_ascii_lowercase();
    let ext = ext_override.unwrap_or_else(|| {
        if lower.contains(".jpeg") || lower.contains(".jpg") {
            "jpg"
        } else if lower.contains(".webp") {
            "webp"
        } else if lower.contains(".png") {
            "png"
        } else if lower.contains(".mp4")
            || lower.contains("video")
            || lower.contains("/play/")
            || lower.contains("playwm")
        {
            "mp4"
        } else {
            "jpg"
        }
    });
    format!("{}_{}.{}", prefix, index, ext)
}

pub enum MediaDownload {
    Data(Vec<u8>),
    TooLarge,
    Failed,
}

fn open_media(url: &str, user_agent: &str) -> Option<(ureq::Response, Option<usize>)> {
    let response = ureq::get(url).set("User-Agent", user_agent).call().ok()?;
    let declared = response
        .header("Content-Length")
        .and_then(|len| len.parse::<usize>().ok());
    Some((response, declared))
}

fn read_media(response: ureq::Response, max_bytes: usize) -> MediaDownload {
    let mut bytes = Vec::with_capacity(max_bytes.min(DISCORD_MAX_UPLOAD_BYTES));
    let read = response
        .into_reader()
        .take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes);
    match read {
        Err(_) => MediaDownload::Failed,
        Ok(_) if bytes.len() > max_bytes => MediaDownload::TooLarge,
        Ok(_) => MediaDownload::Data(bytes),
    }
}

pub struct MediaGallery {
    attachments: Vec<serenity::CreateAttachment<'static>>,
    items: Vec<serenity::CreateMediaGalleryItem<'static>>,
    remaining: usize,
    spoiler: bool,
}

impl Default for MediaGallery {
    fn default() -> Self {
        Self {
            attachments: Vec::new(),
            items: Vec::new(),
            remaining: DISCORD_MAX_UPLOAD_BYTES,
            spoiler: false,
        }
    }
}

impl MediaGallery {
    pub fn remaining(&self) -> usize {
        self.remaining
    }

    pub async fn download_all(&self, requests: &[(&str, &str)]) -> Vec<MediaDownload> {
        let slots = DISCORD_MAX_GALLERY_ITEMS.saturating_sub(self.items.len());
        let opens: Vec<_> = requests
            .iter()
            .take(slots)
            .map(|(url, user_agent)| {
                let (url, user_agent) = (url.to_string(), user_agent.to_string());
                tokio::task::spawn_blocking(move || open_media(&url, &user_agent))
            })
            .collect();

        let mut budget = self.remaining;
        let mut reads = Vec::with_capacity(opens.len());
        for open in opens {
            reads.push(match open.await.ok().flatten() {
                None => Err(MediaDownload::Failed),
                Some((_, Some(len))) if len > budget => Err(MediaDownload::TooLarge),
                Some((response, declared)) => {
                    let cap = declared.unwrap_or(budget);
                    budget -= cap;
                    Ok(tokio::task::spawn_blocking(move || {
                        read_media(response, cap)
                    }))
                }
            });
        }

        let mut downloads = Vec::with_capacity(reads.len());
        for read in reads {
            downloads.push(match read {
                Ok(handle) => handle.await.unwrap_or(MediaDownload::Failed),
                Err(download) => download,
            });
        }
        downloads
    }

    pub fn accept(&mut self, url: &str, download: MediaDownload) -> Option<Vec<u8>> {
        if self.items.len() >= DISCORD_MAX_GALLERY_ITEMS {
            return None;
        }
        match download {
            MediaDownload::Data(data) if data.len() <= self.remaining => Some(data),
            MediaDownload::Data(_) | MediaDownload::TooLarge => {
                self.link(url);
                None
            }
            MediaDownload::Failed => {
                warn!("Failed to download media: {}", url);
                None
            }
        }
    }

    pub async fn add_all(&mut self, prefix: &str, items: &[(&str, &str, Option<&str>)]) {
        let requests: Vec<(&str, &str)> = items.iter().map(|(url, ua, _)| (*url, *ua)).collect();
        let downloads = self.download_all(&requests).await;
        for (i, ((url, _, ext), download)) in items.iter().zip(downloads).enumerate() {
            if let Some(data) = self.accept(url, download) {
                self.attach(data, media_filename(prefix, i, url, *ext));
            }
        }
    }

    pub fn attach(&mut self, data: Vec<u8>, filename: String) {
        self.remaining = self.remaining.saturating_sub(data.len());
        let attachment_url = format!("attachment://{}", filename);
        self.attachments
            .push(serenity::CreateAttachment::bytes(data, filename));
        self.push_item(attachment_url);
    }

    pub fn link(&mut self, url: &str) {
        if self.items.len() >= DISCORD_MAX_GALLERY_ITEMS {
            return;
        }
        debug!("Linking media instead of attaching: {}", url);
        self.push_item(url.to_string());
    }

    pub fn spoiler(mut self, spoiler: bool) -> Self {
        self.spoiler = spoiler;
        self
    }

    fn push_item(&mut self, url: String) {
        self.items.push(
            serenity::CreateMediaGalleryItem::new(serenity::CreateUnfurledMediaItem::new(url))
                .spoiler(self.spoiler),
        );
    }
}

const MARKDOWN_CHARS: &str = "\\*_~`|<>[]()#-";

pub fn escape_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if MARKDOWN_CHARS.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn map_outside_urls(text: &str, mut f: impl FnMut(&str) -> String) -> String {
    static URL_PATTERN: OnceLock<regex::Regex> = OnceLock::new();
    let pattern = URL_PATTERN.get_or_init(|| regex::Regex::new(r"https?://\S+").unwrap());

    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for url in pattern.find_iter(text) {
        out.push_str(&f(&text[last..url.start()]));
        out.push_str(url.as_str());
        last = url.end();
    }
    out.push_str(&f(&text[last..]));
    out
}

pub fn render_template(template: &str, values: &[(&str, &str, bool)]) -> String {
    static PLACEHOLDER: OnceLock<regex::Regex> = OnceLock::new();
    let pattern = PLACEHOLDER.get_or_init(|| regex::Regex::new(r"\{(\w+)\}").unwrap());
    pattern
        .replace_all(template, |caps: &regex::Captures| {
            let Some((_, value, escape)) = values.iter().find(|(key, ..)| *key == &caps[1]) else {
                return caps[0].to_string();
            };
            let start = caps.get(0).unwrap().start();
            let in_code = template[..start].matches('`').count() % 2 == 1;
            if *escape && !in_code {
                escape_markdown(value)
            } else {
                value.to_string()
            }
        })
        .into_owned()
}

pub fn escape_code_block(text: &str) -> String {
    text.replace("``", "`\u{200b}`")
}

pub fn escape_text(text: &str) -> String {
    map_outside_urls(text, escape_markdown)
}

pub fn author_header(author: &str, handle: &str) -> String {
    if author.is_empty() || author == handle {
        format!("**@{}**", escape_markdown(handle))
    } else {
        format!(
            "**{}** (@{})",
            escape_markdown(author),
            escape_markdown(handle)
        )
    }
}

const SENT_BY_PREFIX: &str = "-# Sent by <@";

pub fn parse_timestamp(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|t| t.timestamp())
}

pub fn with_timestamp(header: String, created_at: Option<i64>) -> String {
    match created_at {
        Some(created_at) => format!("{header} · <t:{created_at}:R>"),
        None => header,
    }
}

pub fn inline_code(text: &str) -> String {
    format!("`{}`", text.replace('`', "'"))
}

pub fn sent_by_footer(user_id: serenity::UserId) -> String {
    format!("{SENT_BY_PREFIX}{user_id}>")
}

pub fn extract_sent_by_footer(content: &str) -> Option<&str> {
    let start = content.rfind(&format!("\n{SENT_BY_PREFIX}"))?;
    let rest = &content[start..];
    let end = rest.find('>')?;
    Some(&rest[..=end])
}

pub fn try_with_sent_by(page: &str, user_id: serenity::UserId) -> Option<String> {
    let footer = sent_by_footer(user_id);
    (page.len() + footer.len() < DISCORD_MESSAGE_LIMIT).then(|| format!("{page}\n{footer}"))
}

pub fn with_sent_by(response: String, user_id: serenity::UserId) -> String {
    fit_with_footer(response, &format!("\n{}", sent_by_footer(user_id)))
}

pub fn fit_with_footer(response: String, footer: &str) -> String {
    let max_body = DISCORD_MESSAGE_LIMIT - footer.len();
    if response.len() <= max_body {
        return response + footer;
    }
    let truncate_at = TRUNCATED_MESSAGE_LIMIT.min(max_body.saturating_sub(30));
    let truncate_at = floor_char_boundary(&response, truncate_at);
    format!(
        "{}...\n```\n(Content too long){}",
        &response[..truncate_at],
        footer
    )
}

pub fn template_block(template: &str) -> String {
    if template.trim().is_empty() {
        return "None".to_string();
    }
    format!("\n```\n{}\n```", escape_code_block(template))
}

pub fn post_container(
    header: String,
    body: &str,
    trailer: &str,
    gallery: MediaGallery,
    user_id: serenity::UserId,
    accent: u32,
) -> (
    Vec<serenity::CreateAttachment<'static>>,
    serenity::CreateContainer<'static>,
) {
    let footer = sent_by_footer(user_id);
    let mut content = header;
    if !body.is_empty() {
        if !content.is_empty() {
            content.push('\n');
        }
        let used = utf16_len(&content) + utf16_len(trailer) + utf16_len(&footer);
        content.push_str(&truncate_text(
            body,
            DISCORD_MAX_TEXT_CHARS.saturating_sub(used),
        ));
    }
    content.push_str(trailer);

    let mut components = Vec::new();
    if !content.is_empty() {
        components.push(serenity::CreateContainerComponent::TextDisplay(
            serenity::CreateTextDisplay::new(content),
        ));
    }
    if !gallery.items.is_empty() {
        components.push(serenity::CreateContainerComponent::MediaGallery(
            serenity::CreateMediaGallery::new(gallery.items),
        ));
    }
    components.push(serenity::CreateContainerComponent::TextDisplay(
        serenity::CreateTextDisplay::new(footer),
    ));

    let container = serenity::CreateContainer::new(components).accent_color(accent);
    (gallery.attachments, container)
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub fn truncate_text(text: &str, max: usize) -> String {
    if utf16_len(text) <= max {
        return text.to_string();
    }

    if max == 0 {
        return String::new();
    }
    let budget = max - 1;
    let mut used = 0;
    let mut cut = 0;
    for (i, c) in text.char_indices() {
        used += c.len_utf16();
        if used > budget {
            break;
        }
        cut = i + c.len_utf8();
    }

    let head = &text[..cut];
    let head = if text[cut..].starts_with(char::is_whitespace) {
        head
    } else if let Some(i) = head.rfind(char::is_whitespace).filter(|&i| i > 0) {
        &head[..i]
    } else {
        head.trim_end_matches('\\')
    };
    let head = strip_open_link(head).trim_end();
    let head = head.strip_suffix("\n>").unwrap_or(head);
    format!("{}…", head)
}

fn strip_open_link(text: &str) -> &str {
    let unescaped_open = text.char_indices().rev().find(|&(i, c)| {
        c == '[' && text[..i].chars().rev().take_while(|&b| b == '\\').count() % 2 == 0
    });
    match unescaped_open {
        Some((i, _)) if !text[i..].contains(">)") => &text[..i],
        _ => text,
    }
}

pub async fn mp4_to_gif(data: Vec<u8>) -> Option<Vec<u8>> {
    use crate::constants::{GIF_FPS, GIF_MAX_UPLOAD_BYTES, GIF_MAX_WIDTH};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut input = std::env::temp_dir();
    input.push(format!("genesis_gif_{}_{}.mp4", std::process::id(), seq));

    tokio::task::spawn_blocking(move || {
        std::fs::write(&input, &data).ok()?;
        let filter = format!(
            "fps={},scale='min({},iw)':-2:flags=lanczos,split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer",
            GIF_FPS, GIF_MAX_WIDTH
        );
        let output = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-i"])
            .arg(&input)
            .args(["-vf", &filter, "-f", "gif", "-"])
            .output();
        let _ = std::fs::remove_file(&input);

        let output = output.ok()?;
        if !output.status.success() || output.stdout.is_empty() {
            return None;
        }
        if output.stdout.len() > GIF_MAX_UPLOAD_BYTES {
            return None;
        }
        Some(output.stdout)
    })
    .await
    .ok()?
}

pub async fn spawn_blocking_fetch<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Box<dyn std::error::Error + Send + Sync>> + Send + 'static,
) -> Result<T, Box<dyn std::error::Error + Send + Sync>> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) })?
}

pub enum SettingCheck {
    TikTok,
    Instagram,
    Twitter,
    Bsky,
    Streamable,
    GitLinks,
    GitDiffs,
}

pub fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

pub fn is_valid_domain(domain: &str) -> bool {
    domain.contains('.')
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

pub fn normalize_domain(domain: &str) -> String {
    let lower = domain.trim().to_ascii_lowercase();
    let stripped = lower
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("www.");
    stripped
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_string()
}

pub fn extract_host(url: &str) -> Option<&str> {
    let scheme_end = url.find("://")?;
    let after_scheme = &url[scheme_end + 3..];
    let host = after_scheme.split('/').next()?.split('?').next()?;
    let host = host.split(':').next()?;
    if host.is_empty() { None } else { Some(host) }
}

pub fn host_matches_blocked(host: &str, blocked: &str) -> bool {
    let host = host.trim_start_matches("www.").to_ascii_lowercase();
    let blocked = blocked.trim_start_matches("www.").to_ascii_lowercase();
    host_under_domain(&host, &blocked)
}

pub async fn fetch_blocklist(
    pool: Option<&PgPool>,
    guild_id: Option<serenity::GuildId>,
) -> Vec<String> {
    let Some(pool) = pool else {
        return Vec::new();
    };
    let guild_id_str = guild_id.map(|g| g.to_string());
    match db::fetch_blocked_domains(pool, guild_id_str.as_deref()).await {
        Ok(b) => b,
        Err(e) => {
            warn!("Failed to fetch blocked domains: {}", e);
            Vec::new()
        }
    }
}

pub fn is_url_in_blocklist(url: &str, blocklist: &[String]) -> bool {
    if blocklist.is_empty() {
        return false;
    }
    let Some(host) = extract_host(url) else {
        return false;
    };
    blocklist.iter().any(|b| host_matches_blocked(host, b))
}

pub fn is_safe_host(host: &str) -> bool {
    let host = host.split(':').next().unwrap_or(host);

    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return !ip.is_loopback()
            && !ip.is_private()
            && !ip.is_link_local()
            && !ip.is_unspecified()
            && !ip.is_broadcast();
    }
    if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
        return !ip.is_loopback() && !ip.is_unspecified();
    }

    let lower = host.to_lowercase();
    if lower == "localhost"
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".lan")
        || lower.ends_with(".localdomain")
    {
        return false;
    }

    true
}

pub async fn pre_check_user(user_id: serenity::UserId, pool: Option<&PgPool>) -> bool {
    let Some(pool) = pool else {
        return true;
    };

    match db::is_user_blacklisted(pool, &user_id.to_string()).await {
        Ok(true) => false,
        Err(e) => {
            warn!("Failed to check user blacklist: {}", e);
            true
        }
        _ => true,
    }
}

pub async fn can_auto_process_user(user_id: serenity::UserId, pool: Option<&PgPool>) -> bool {
    if !pre_check_user(user_id, pool).await {
        return false;
    }

    let Some(pool) = pool else {
        return true;
    };

    match db::is_user_opted_out(pool, &user_id.to_string()).await {
        Ok(true) => false,
        Err(e) => {
            warn!("Failed to check user opt-out: {}", e);
            true
        }
        _ => true,
    }
}

pub async fn pre_check(
    msg: &serenity::Message,
    pool: Option<&PgPool>,
    setting: SettingCheck,
) -> bool {
    if msg.author.bot() {
        return false;
    }

    if !can_auto_process_user(msg.author.id, pool).await {
        return false;
    }

    let Some(pool) = pool else {
        return true;
    };

    if let Some(guild_id) = msg.guild_id {
        match db::is_server_blacklisted(pool, &guild_id.to_string()).await {
            Ok(true) => return false,
            Err(e) => warn!("Failed to check server blacklist: {}", e),
            _ => {}
        }

        match db::get_server_settings(pool, &guild_id.to_string()).await {
            Ok(settings) => {
                let enabled = match setting {
                    SettingCheck::TikTok => settings.tiktok_enabled,
                    SettingCheck::Instagram => settings.instagram_enabled,
                    SettingCheck::Twitter => settings.twitter_enabled,
                    SettingCheck::Bsky => settings.bsky_enabled,
                    SettingCheck::Streamable => settings.streamable_enabled,
                    SettingCheck::GitLinks => settings.git_links_enabled,
                    SettingCheck::GitDiffs => settings.git_diffs_enabled,
                };
                if !enabled {
                    return false;
                }
            }
            Err(e) => warn!("Failed to fetch server settings: {}", e),
        }
    }

    true
}

pub fn parse_duration_secs(input: &str) -> Option<u64> {
    let input = input.trim().to_ascii_lowercase();
    if input.is_empty() {
        return None;
    }

    if let Ok(minutes) = input.parse::<u64>() {
        return minutes.checked_mul(60);
    }

    let mut total: u64 = 0;
    let mut number = String::new();
    for ch in input.chars() {
        if ch.is_ascii_digit() {
            number.push(ch);
        } else {
            if number.is_empty() {
                return None;
            }
            let value: u64 = number.parse().ok()?;
            number.clear();
            let unit: u64 = match ch {
                's' => 1,
                'm' => 60,
                'h' => 3600,
                'd' => 86400,
                'w' => 604800,
                _ => return None,
            };
            total = total.checked_add(value.checked_mul(unit)?)?;
        }
    }

    if !number.is_empty() || total == 0 {
        return None;
    }
    Some(total)
}

pub fn format_duration_secs(seconds: u64) -> String {
    const UNITS: &[(u64, &str)] = &[(86400, "d"), (3600, "h"), (60, "m"), (1, "s")];
    let mut remaining = seconds;
    let mut parts = Vec::new();
    for (size, unit) in UNITS {
        if remaining >= *size {
            parts.push(format!("{}{}", remaining / size, unit));
            remaining %= size;
        }
    }
    parts.join("")
}

pub fn parse_message_id(input: &str) -> Option<serenity::MessageId> {
    let last = input.trim().rsplit('/').next()?.trim();
    last.parse::<u64>().ok().map(serenity::MessageId::new)
}
