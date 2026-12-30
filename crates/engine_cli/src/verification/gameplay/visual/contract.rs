use super::*;
use crate::scenario::{self, Assertion, ScenarioRequest};
use std::collections::BTreeSet;

pub const POLICY: &str = "checks/visual.json";
pub(super) const MAX_FRAMES: usize = 24;
const MAX_INPUTS: u32 = 3600;

/// The same policy may be tried inline or installed in the project. An
/// installed policy cannot be suppressed or replaced in an individual request.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VisualPlan {
    pub viewport: [u32; 2],
    pub software: bool,
    pub cases: Vec<VisualCase>,
}
impl Default for VisualPlan {
    fn default() -> Self {
        Self {
            viewport: [800, 450],
            software: false,
            cases: vec![],
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VisualCase {
    pub name: String,
    pub scenario: Tape,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<[u32; 2]>,
    pub checkpoints: Vec<Checkpoint>,
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<Baseline>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Tape {
    Declared(String),
    Inline(Box<ScenarioRequest>),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Assertion>,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Baseline {
    pub id: String,
    #[serde(default)]
    pub channel_tolerance: u8,
    #[serde(default)]
    pub max_diff_percent: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Rule {
    Visible {
        entity: String,
        #[serde(default = "one_pixel")]
        min_pixels: u32,
        #[serde(default)]
        fully_in_frame: bool,
    },
    Readable {
        entity: String,
        #[serde(default = "default_font")]
        min_font_px: f32,
        #[serde(default = "default_contrast")]
        min_contrast: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contains: Option<String>,
    },
    Unobstructed {
        entity: String,
        #[serde(default)]
        max_occlusion_percent: f64,
    },
    NoOverlap {
        entity: String,
        other: String,
        #[serde(default)]
        max_overlap_percent: f64,
    },
    Inside {
        entity: String,
        /// Normalized x, y, width and height on the game surface.
        rect: [f32; 4],
    },
}

fn default_font() -> f32 {
    12.
}
fn default_contrast() -> f64 {
    4.5
}
fn one_pixel() -> u32 {
    1
}

pub(super) fn valid_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn name_ok(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(super) fn validate_size(size: [u32; 2]) -> Result<(), CliError> {
    if !size.iter().all(|n| (1..=2048).contains(n)) {
        return Err(invalid("Visual viewports must be 1–2048 pixels per side"));
    }
    Ok(())
}

impl Rule {
    pub(super) fn entity(&self) -> &str {
        match self {
            Self::Visible { entity, .. }
            | Self::Readable { entity, .. }
            | Self::Unobstructed { entity, .. }
            | Self::NoOverlap { entity, .. }
            | Self::Inside { entity, .. } => entity,
        }
    }

    fn validate(&self) -> Result<(), CliError> {
        let pct = |n: &f64| (0.0..=100.).contains(n);
        let valid = match self {
            Self::Visible { min_pixels, .. } => (1..=4_194_304).contains(min_pixels),
            Self::Readable {
                min_font_px,
                min_contrast,
                contains,
                ..
            } => {
                (1.0..=2048.).contains(min_font_px)
                    && (1.0..=21.).contains(min_contrast)
                    && contains
                        .as_ref()
                        .is_none_or(|s| !s.trim().is_empty() && s.len() <= 256)
            }
            Self::Unobstructed {
                max_occlusion_percent,
                ..
            } => pct(max_occlusion_percent),
            Self::NoOverlap {
                entity,
                other,
                max_overlap_percent,
            } => {
                engine_model::is_canonical_uuid(other)
                    && entity != other
                    && pct(max_overlap_percent)
            }
            Self::Inside {
                rect: [x, y, w, h], ..
            } => *x >= 0. && *y >= 0. && *w > 0. && *h > 0. && x + w <= 1. && y + h <= 1.,
        };
        if !valid || !engine_model::is_canonical_uuid(self.entity()) {
            return Err(invalid(
                "Check the visual rule's entity UUID, bounds, percentages and thresholds",
            ));
        }
        Ok(())
    }
}

impl VisualCase {
    pub(super) fn rules<'a>(&'a self, point: &'a Checkpoint) -> impl Iterator<Item = &'a Rule> {
        self.rules.iter().chain(&point.rules)
    }

    pub(in crate::verification::gameplay) fn scenario(
        &self,
        batch: &Batch,
    ) -> Result<ScenarioRequest, CliError> {
        let scenario = match &self.scenario {
            Tape::Declared(path) => {
                &batch
                    .suite
                    .scenarios
                    .iter()
                    .find(|s| s.path() == path)
                    .ok_or_else(|| invalid("A visual scenario path must name an engine.toml test"))?
                    .request
            }
            Tape::Inline(case) => case,
        };
        self.validate_scenario(scenario)?;
        Ok(scenario.clone())
    }

    fn validate_scenario(&self, scenario: &ScenarioRequest) -> Result<(), CliError> {
        scenario::validate_request(scenario)?;
        if json_byte_len(scenario)? > MAX_REQUEST {
            return Err(invalid("Expanded visual scenario exceeds 1 MiB"));
        }
        if scenario.ticks > MAX_INPUTS
            || self
                .checkpoints
                .iter()
                .any(|c| c.at.is_some_and(|n| n > scenario.ticks))
        {
            return Err(invalid(
                "Visual cases permit up to 3600 inputs with checkpoints inside the tape",
            ));
        }
        Ok(())
    }
}

pub(super) fn targets<'a>(rules: impl Iterator<Item = &'a Rule>) -> BTreeMap<String, bool> {
    let mut ids = BTreeMap::new();
    for rule in rules {
        let text = matches!(rule, Rule::Readable { .. });
        *ids.entry(rule.entity().to_owned()).or_insert(false) |= text;
        if let Rule::NoOverlap { other, .. } = rule {
            ids.entry(other.clone()).or_insert(false);
        }
    }
    ids
}

impl VisualPlan {
    pub(crate) fn validate(&self) -> Result<(), CliError> {
        validate_size(self.viewport)?;
        let mut names = BTreeSet::new();
        let mut checkpoints = 0;
        let mut pixels = 0u64;
        for case in &self.cases {
            if !name_ok(&case.name) || !names.insert(&case.name) || case.checkpoints.is_empty() {
                return Err(invalid(
                    "Give each visual case a unique short name and at least one checkpoint",
                ));
            }
            let [w, h] = case.viewport.unwrap_or(self.viewport);
            validate_size([w, h])?;
            if let Tape::Inline(scenario) = &case.scenario {
                case.validate_scenario(scenario)?;
            }
            if let Some(b) = &case.baseline
                && (!valid_id(&b.id) || !(0.0..=100.).contains(&b.max_diff_percent))
            {
                return Err(invalid(
                    "Expected a visual baseline ID and max_diff_percent in 0..100",
                ));
            }
            let mut labels = BTreeSet::new();
            for point in &case.checkpoints {
                checkpoints += 1;
                pixels += 3 * u64::from(w) * u64::from(h);
                if !name_ok(&point.name)
                    || !labels.insert(&point.name)
                    || point.at.is_some() == point.when.is_some()
                {
                    return Err(invalid(
                        "Name each checkpoint once and specify exactly one of at or when",
                    ));
                }
                if let Some(assertion) = &point.when {
                    scenario::validate_assertions(std::slice::from_ref(assertion))?;
                }
                if case.rules.len() + point.rules.len() > 16 || targets(case.rules(point)).len() > 4
                {
                    return Err(invalid(
                        "Each visual checkpoint allows 16 rules over at most four entities",
                    ));
                }
                for rule in case.rules(point) {
                    rule.validate()?;
                }
            }
        }
        if checkpoints > MAX_FRAMES / 3 || pixels > 48 * 1024 * 1024 {
            return Err(invalid(
                "A visual plan permits eight checkpoints and at most 48 Mi pixels including neighboring frames",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub evidence_id: String,
    pub reviewer: String,
    pub notes: String,
    pub approved: bool,
}
impl Review {
    pub(crate) fn validate(&self) -> Result<(), CliError> {
        if !valid_id(&self.evidence_id)
            || self.reviewer.trim().is_empty()
            || self.reviewer.len() > 128
            || self.notes.trim().is_empty()
            || self.notes.len() > 1024
            || !self.approved
        {
            return Err(invalid(
                "A visual approval requires the evidence ID, reviewer, inspection notes and approved=true",
            ));
        }
        Ok(())
    }
}
