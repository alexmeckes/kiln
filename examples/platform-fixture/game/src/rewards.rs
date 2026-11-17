//! One earned grant increments the wallet. The platform owns delivery identity.
use engine_core::{
    EngineBuilder, EngineWorld, SystemDescriptor, TickContext,
    progress::{ProgressContract, ProgressResources},
};
use engine_platform::{
    api,
    manifest::Placement,
    state::{Grant, InboxItem},
    wire::{AdFormat, PlatformRequest},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

const WALLET: &str = "fixture.wallet@1";
const BONUS: &str = "bonus";

#[derive(Clone, Default, Serialize, Deserialize)]
struct Wallet {
    coins: u32,
}

pub(super) fn placement() -> Placement {
    Placement {
        key: BONUS.into(),
        format: AdFormat::Rewarded,
    }
}

pub(super) fn install(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_resource(WALLET, Wallet::default(), |_| Ok(()))?;
    builder.register_progress(ProgressContract::new::<Wallet>(
        "games.platform-fixture",
        1,
        json!({"type":"object"}),
        |_| Ok(()),
        |world| {
            world
                .resource::<Wallet>()
                .cloned()
                .ok_or_else(|| "missing wallet".into())
        },
        |wallet| {
            let mut resources = ProgressResources::new();
            resources.insert(WALLET, wallet.clone())?;
            Ok(resources)
        },
    )?)?;
    builder.register_action("preload_reward", "Preload the rewarded placement", 0., 1.)?;
    builder.register_action("request_reward", "Show the rewarded placement", 0., 1.)?;
    builder.add_system(
        SystemDescriptor::new("platform_fixture.reward")
            .writes("engine.platform@1")
            .writes(WALLET),
        update,
    )?;
    Ok(())
}

fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if context.input.action("preload_reward") > 0. {
        api::set_ad_preload(world, [AdFormat::Rewarded]).map_err(|e| format!("preload: {e:?}"))?;
    }
    if context.input.action("request_reward") > 0. {
        api::request(
            world,
            PlatformRequest::AdsShow {
                format: AdFormat::Rewarded,
                placement: BONUS.into(),
            },
            None,
        )
        .map_err(|e| format!("show: {e:?}"))?;
    }
    for item in api::take_inbox(world) {
        if matches!(item, InboxItem::Grant(Grant::AdReward { placement, .. }) if placement == BONUS)
        {
            let wallet = world.resource_mut::<Wallet>().ok_or("missing wallet")?;
            wallet.coins = wallet.coins.checked_add(1).ok_or("wallet overflow")?;
        }
    }
    Ok(())
}
