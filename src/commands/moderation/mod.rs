pub mod autopurge;
pub mod ban;
pub mod kick;
pub mod purge;
pub mod status;

pub use autopurge::autopurge;
pub use ban::ban;
pub use kick::kick;
pub use purge::{purge, purge_from_here, purge_user};

use crate::{Context, Data};
use poise::serenity_prelude as serenity;

pub fn commands() -> Vec<poise::Command<Data, crate::Error>> {
    vec![
        ban(),
        kick(),
        purge(),
        purge_from_here(),
        purge_user(),
        autopurge(),
    ]
}

pub(super) fn get_highest_role(
    ctx: Context<'_>,
    guild_id: serenity::GuildId,
    member: &serenity::Member,
) -> i16 {
    let Some(guild) = ctx.cache().guild(guild_id) else {
        return 0;
    };
    member
        .roles
        .iter()
        .filter_map(|role_id| guild.roles.get(role_id))
        .map(|role| role.position)
        .max()
        .unwrap_or(0)
}
