# Genesis

Discord bot with GitHub/GitLab integration, Twitter/TikTok/Instagram link handling, and moderation features.

## Docker Registry

```
registry.heliopolis.live/atums/genesis
```

## Environment Variables

Required:
- `DISCORD_TOKEN` - Discord bot token
- `DATABASE_URL` - PostgreSQL database connection string

Optional:
- `ENVIRONMENT` - Environment name (default: "development")
- `PREFIX` - Command prefix (default: "!")
- `OWNER_ID` - Discord user ID for owner-only commands

## Commands

### General
- `/ping` - Check bot latency

### Utility
- `/checkperms` - Check bot permissions
- `/time` - Get current time in a timezone

### Moderation
- `/ban` - Ban a user from the server
- `/kick` - Kick a user from the server
- `/purge` - Bulk delete recent messages, filtered by message range, type, user, text, or age
- `Purge from here` - Right-click a message, Apps, to delete it and everything after it
- `Purge messages` - Right-click a user, Apps, to delete their last 100 messages in the channel
- `/autopurge` - Purge a channel on a schedule
  - `/autopurge add` - Purge a channel every interval, optionally only one message type
  - `/autopurge list` - List this server's auto purges
  - `/autopurge remove` - Stop purging a channel
- `/blacklist` - Manage user/server blacklists (owner only)
  - `/blacklist add` - Add user to blacklist
  - `/blacklist remove` - Remove user from blacklist
  - `/blacklist add_server` - Add server to blacklist
  - `/blacklist remove_server` - Remove server from blacklist
- `/leave_server` - Make the bot leave a server (owner only)

### Settings
- `/settings toggle` - Toggle features per server (requires Administrator)
  - `git_diffs` - GitHub/GitLab commit diffs
  - `git_compares` - GitHub/GitLab compare views
  - `git_links` - GitHub/GitLab file links
  - `twitter` - Twitter link embeds
  - `tiktok` - TikTok link embeds
  - `instagram` - Instagram post embeds

## Features

### Automatic Link Handling
- GitHub/GitLab commit diffs with pagination
- GitHub/GitLab file links with code snippets
- Twitter post embeds with media
- TikTok video embeds
- Instagram post embeds with media

All automatic features can be toggled per server using the `/settings toggle` command.
