use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// 3D Harmonic soft-body shapes for the cute Sui Droplet ("น้องหยดน้ำ") mascot.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum DropletShape {
    #[default]
    ClassicTear,
    ChubbyMochi,
    AquaJellyfish,
    RainSpirit,
    SuiDragonChibi,
}

/// Tactile 3D shader materials inspired by OpenBot plush/felt + water glass aesthetics.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum DropletMaterial {
    #[default]
    AquaGlass,
    JellySlime,
    PlushFelt,
    CyberMercury,
}

/// Friendly resting faces for IDLE state (never stuck angry/sad).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RestingExpression {
    #[default]
    Cheerful,
    Attentive,
    Curious,
    Proud,
    CalmZen,
    Excited,
    Shy,
    Cool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum DropletParticles {
    None,
    #[default]
    Bubbles,
    Sparkles,
    OrbitDrops,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum DropletHeadgear {
    #[default]
    None,
    LotusLeaf,
    DevHeadphones,
    BuilderHelmet,
    IceCrown,
    BotAntenna,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum DropletEyewear {
    #[default]
    None,
    NerdGlasses,
    PixelShades,
    CyberVisor,
}

/// Complete 5-axis 3D Sui Droplet mascot appearance configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SuiDropletConfig {
    pub shape: DropletShape,
    pub material: DropletMaterial,
    pub primary_color: String,
    pub core_glow_color: String,
    pub accent_color: String,
    pub particles: DropletParticles,
    pub resting_expression: RestingExpression,
    pub headgear: DropletHeadgear,
    pub eyewear: DropletEyewear,
}

impl Default for SuiDropletConfig {
    fn default() -> Self {
        Self {
            shape: DropletShape::ClassicTear,
            material: DropletMaterial::AquaGlass,
            primary_color: "#5CC8FF".to_string(),
            core_glow_color: "#A8F0FF".to_string(),
            accent_color: "#38BDF8".to_string(),
            particles: DropletParticles::Bubbles,
            resting_expression: RestingExpression::Cheerful,
            headgear: DropletHeadgear::LotusLeaf,
            eyewear: DropletEyewear::None,
        }
    }
}
