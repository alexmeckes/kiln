//! Conservative selected-skin correspondence proposals. Names and topology are
//! evidence, never an anatomical guarantee or automatic permission to retarget.
use crate::{AssetNode, CharacterAsset, Diagnostic, RetargetMapping};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RigMappingSource {
    pub nodes: Vec<AssetNode>,
    pub joints: Vec<usize>,
}
impl RigMappingSource {
    /// Consumes geometry so callers need not retain two decoded meshes/textures.
    pub fn from_asset(asset: CharacterAsset, skin: usize) -> Result<Self, Diagnostic> {
        let joints = asset
            .skins
            .get(skin)
            .ok_or_else(|| error("rig_mapping_skin", "Selected skin index does not exist"))?
            .joints
            .clone();
        Ok(Self {
            nodes: asset.nodes,
            joints,
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MappingEvidence {
    pub source_node: usize,
    pub target_node: usize,
    pub source_name: String,
    pub target_name: String,
    pub method: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MappingIssue {
    pub source_node: usize,
    pub code: String,
    pub candidates: Vec<usize>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RigMappingProposal {
    pub algorithm: String,
    pub mapping: Vec<RetargetMapping>,
    pub evidence: Vec<MappingEvidence>,
    pub unresolved: Vec<MappingIssue>,
    pub unmapped_target: Vec<usize>,
    pub review_required: bool,
}
#[cold]
#[inline(never)]
fn error(code: &str, message: &str) -> Diagnostic {
    Diagnostic::new(code, "/rig_mapping", message)
}
struct Skeleton<'a> {
    source: &'a RigMappingSource,
    parents: BTreeMap<usize, Option<usize>>,
    names: BTreeMap<usize, Name>,
}
struct Name {
    normalized: String,
    canonical: String,
    generic: bool,
}
fn name(raw: &str) -> Name {
    let raw = raw.rsplit(':').next().unwrap_or(raw).to_ascii_lowercase();
    let tokens: Vec<_> = raw
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let mut normalized = tokens.concat();
    if let Some(rest) = normalized.strip_prefix("mixamorig") {
        normalized = rest.into();
    }
    let generic = normalized.is_empty()
        || ["node", "bone", "joint"].iter().any(|prefix| {
            normalized
                .strip_prefix(prefix)
                .is_some_and(|tail| tail.chars().all(|c| c.is_ascii_digit()))
        });
    let mut base = normalized.clone();
    let mut side = "";
    for candidate in ["left", "right"] {
        if let Some(rest) = base
            .strip_prefix(candidate)
            .or_else(|| base.strip_suffix(candidate))
        {
            side = candidate;
            base = rest.into();
            break;
        }
    }
    if side.is_empty() {
        if let Some(token) = tokens.first().filter(|s| **s == "l" || **s == "r") {
            side = if *token == "l" { "left" } else { "right" };
            base = base[1..].into();
        } else if let Some(token) = tokens.last().filter(|s| **s == "l" || **s == "r") {
            side = if *token == "l" { "left" } else { "right" };
            base.pop();
        }
    }
    let role = match base.as_str() {
        "hips" | "hip" | "pelvis" => "pelvis",
        "arm" | "upperarm" => "upperarm",
        "forearm" | "lowerarm" => "lowerarm",
        "upleg" | "upperleg" | "thigh" => "thigh",
        "leg" | "lowerleg" | "calf" | "shin" => "calf",
        "toebase" | "toe" | "toes" => "toe",
        _ => &base,
    };
    Name {
        normalized,
        canonical: format!("{side}{role}"),
        generic,
    }
}
impl<'a> Skeleton<'a> {
    fn new(source: &'a RigMappingSource) -> Result<Self, Diagnostic> {
        crate::retarget::nodes_valid(&source.nodes, "/rig_mapping/nodes")?;
        let joints: BTreeSet<_> = source.joints.iter().copied().collect();
        if joints.is_empty()
            || joints.len() > 64
            || joints.len() != source.joints.len()
            || joints.iter().any(|n| *n >= source.nodes.len())
            || source
                .nodes
                .iter()
                .any(|n| n.name.len() > 256 || n.name.chars().any(char::is_control))
        {
            return Err(error(
                "rig_mapping_bounds",
                "Selected skin requires1..64 distinct existing joints and bounded node names",
            ));
        }
        let parents = joints
            .iter()
            .map(|n| {
                let mut parent = source.nodes[*n].parent;
                while let Some(p) = parent {
                    if joints.contains(&p) {
                        break;
                    }
                    parent = source.nodes[p].parent;
                }
                (*n, parent)
            })
            .collect();
        let names = joints
            .iter()
            .map(|n| (*n, name(&source.nodes[*n].name)))
            .collect();
        Ok(Self {
            source,
            parents,
            names,
        })
    }
    fn shape(&self, node: usize) -> String {
        let mut children: Vec<_> = self
            .parents
            .iter()
            .filter(|(_, p)| **p == Some(node))
            .map(|(n, _)| self.shape(*n))
            .collect();
        children.sort();
        format!("({})", children.join(""))
    }
}
fn choices(
    source: &Skeleton<'_>,
    target: &Skeleton<'_>,
    node: usize,
    mapping: &BTreeMap<usize, usize>,
    used: &BTreeSet<usize>,
) -> (Vec<usize>, &'static str) {
    let parent = source.parents[&node];
    if parent.is_some_and(|p| !mapping.contains_key(&p)) {
        return (vec![], "unmapped_parent");
    }
    let target_parent = parent.map(|p| mapping[&p]);
    let available: Vec<_> = target
        .parents
        .iter()
        .filter(|(n, p)| !used.contains(n) && **p == target_parent)
        .map(|(n, _)| *n)
        .collect();
    let name = &source.names[&node];
    if !name.generic {
        let exact: Vec<_> = available
            .iter()
            .copied()
            .filter(|n| !target.names[n].generic && target.names[n].normalized == name.normalized)
            .collect();
        if !exact.is_empty() {
            return (exact, "normalized_name");
        }
        let aliases: Vec<_> = available
            .iter()
            .copied()
            .filter(|n| !target.names[n].generic && target.names[n].canonical == name.canonical)
            .collect();
        if !aliases.is_empty() {
            return (aliases, "role_alias");
        }
    }
    let shape = source.shape(node);
    let structural: Vec<_> = available
        .into_iter()
        .filter(|n| (name.generic || target.names[n].generic) && target.shape(*n) == shape)
        .collect();
    if !structural.is_empty() {
        (structural, "unique_structure")
    } else {
        (vec![], "no_compatible_match")
    }
}
pub fn propose(
    source: &RigMappingSource,
    target: &RigMappingSource,
) -> Result<RigMappingProposal, Vec<Diagnostic>> {
    propose_inner(source, target).map_err(|e| vec![e])
}
fn propose_inner(
    source: &RigMappingSource,
    target: &RigMappingSource,
) -> Result<RigMappingProposal, Diagnostic> {
    let source = Skeleton::new(source)?;
    let target = Skeleton::new(target)?;
    let mut mapping = BTreeMap::new();
    let mut used = BTreeSet::new();
    let mut evidence = BTreeMap::new();
    // Admit a whole frontier together. Never let source index ordering resolve a
    // duplicate-name or symmetric-branch ambiguity by consuming its first target.
    loop {
        let proposals: Vec<_> = source
            .parents
            .keys()
            .filter(|n| !mapping.contains_key(*n))
            .map(|n| {
                let (candidates, method) = choices(&source, &target, *n, &mapping, &used);
                (*n, candidates, method)
            })
            .collect();
        let mut claims = BTreeMap::<usize, usize>::new();
        for (_, candidates, _) in &proposals {
            for candidate in candidates {
                *claims.entry(*candidate).or_default() += 1;
            }
        }
        let mut added = false;
        for (node, candidates, method) in proposals {
            if candidates.len() != 1 || claims[&candidates[0]] != 1 {
                continue;
            }
            let other = candidates[0];
            mapping.insert(node, other);
            used.insert(other);
            added = true;
            evidence.insert(
                node,
                MappingEvidence {
                    source_node: node,
                    target_node: other,
                    source_name: source.source.nodes[node].name.clone(),
                    target_name: target.source.nodes[other].name.clone(),
                    method: method.into(),
                },
            );
        }
        if !added {
            break;
        }
    }
    let unresolved = source
        .parents
        .keys()
        .filter(|n| !mapping.contains_key(*n))
        .map(|n| {
            let (candidates, method) = choices(&source, &target, *n, &mapping, &used);
            MappingIssue {
                source_node: *n,
                code: if candidates.is_empty() {
                    method
                } else {
                    "ambiguous"
                }
                .into(),
                candidates,
            }
        })
        .collect();
    Ok(RigMappingProposal {
        algorithm: "engine.rig-map-names-structure@1".into(),
        mapping: mapping
            .iter()
            .map(|(a, b)| RetargetMapping {
                source_node: *a,
                target_node: *b,
                translation: None,
            })
            .collect(),
        evidence: evidence.into_values().collect(),
        unresolved,
        unmapped_target: target
            .parents
            .keys()
            .filter(|n| !used.contains(n))
            .copied()
            .collect(),
        review_required: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn skeleton(names: &[(&str, Option<usize>)]) -> RigMappingSource {
        RigMappingSource {
            joints: (0..names.len()).collect(),
            nodes: names
                .iter()
                .enumerate()
                .map(|(index, (name, parent))| AssetNode {
                    index,
                    name: (*name).into(),
                    parent: *parent,
                    children: names
                        .iter()
                        .enumerate()
                        .filter(|(_, (_, p))| *p == Some(index))
                        .map(|(i, _)| i)
                        .collect(),
                    local: crate::NodeTransform {
                        translation: [0.; 3],
                        rotation: [0., 0., 0., 1.],
                        scale: [1.; 3],
                    },
                    world_matrix: glam::Mat4::IDENTITY.to_cols_array_2d(),
                    mesh: None,
                    skin: None,
                    active: true,
                })
                .collect(),
        }
    }
    #[test]
    fn aliases_preserve_sides_and_mapping_does_not_depend_on_palette_order() {
        let source = skeleton(&[
            ("mixamorig:Hips", None),
            ("LeftArm", Some(0)),
            ("RightArm", Some(0)),
            ("LeftForeArm", Some(1)),
        ]);
        let mut target = skeleton(&[
            ("pelvis", None),
            ("upper_arm_R", Some(0)),
            ("upper_arm_L", Some(0)),
            ("lower_arm_L", Some(2)),
        ]);
        target.joints.reverse();
        let result = propose(&source, &target).unwrap();
        assert!(result.unresolved.is_empty());
        assert_eq!(
            result
                .mapping
                .iter()
                .map(|v| (v.source_node, v.target_node))
                .collect::<Vec<_>>(),
            vec![(0, 0), (1, 2), (2, 1), (3, 3)]
        );
        assert!(result.review_required);
        assert!(result.evidence.iter().all(|v| v.method == "role_alias"));
    }
    #[test]
    fn symmetric_or_duplicate_branches_are_reported_without_greedy_guesses() {
        let source = skeleton(&[("root", None), ("bone_1", Some(0)), ("bone_2", Some(0))]);
        let target = skeleton(&[("root", None), ("joint_3", Some(0)), ("joint_4", Some(0))]);
        let result = propose(&source, &target).unwrap();
        assert_eq!(result.mapping.len(), 1);
        assert_eq!(result.unresolved.len(), 2);
        assert!(
            result
                .unresolved
                .iter()
                .all(|v| v.code == "ambiguous" && v.candidates == [1, 2])
        );
        let source = skeleton(&[("root", None), ("Hand", Some(0)), ("Hand", Some(0))]);
        let target = skeleton(&[("root", None), ("hand", Some(0))]);
        let result = propose(&source, &target).unwrap();
        assert_eq!(result.mapping.len(), 1);
        assert!(result.unresolved.iter().all(|v| v.code == "ambiguous"));
    }
    #[test]
    fn generic_unique_chain_is_structural_but_opposite_sides_are_not() {
        let source = skeleton(&[("node_0", None), ("bone_1", Some(0))]);
        let target = skeleton(&[("pelvis", None), ("spine", Some(0))]);
        let result = propose(&source, &target).unwrap();
        assert_eq!(result.mapping.len(), 2);
        assert!(
            result
                .evidence
                .iter()
                .all(|v| v.method == "unique_structure")
        );
        let source = skeleton(&[("root", None), ("LeftHand", Some(0)), ("finger", Some(1))]);
        let target = skeleton(&[("root", None), ("RightHand", Some(0)), ("finger", Some(1))]);
        let result = propose(&source, &target).unwrap();
        assert_eq!(result.mapping.len(), 1);
        assert_eq!(result.unresolved[0].code, "no_compatible_match");
        assert_eq!(result.unresolved[1].code, "unmapped_parent");
    }
    #[test]
    fn invalid_cycles_duplicate_joints_and_indices_are_rejected() {
        let valid = skeleton(&[("root", None), ("child", Some(0))]);
        let mut bad = valid.clone();
        bad.nodes[0].parent = Some(1);
        assert!(propose(&bad, &valid).is_err());
        let mut bad = valid.clone();
        bad.joints.push(1);
        assert!(propose(&bad, &valid).is_err());
        let mut bad = valid.clone();
        bad.joints[1] = 50;
        assert!(propose(&bad, &valid).is_err());
    }
}
