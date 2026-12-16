//! Exact, bounded transport deltas. A delta is useful only with its named base;
//! it never relaxes the normal checkpoint or simulation identity validation.
use super::client::frame_bounds;
use super::{MAX_STATE_BYTES, ServerFrame};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_DELTA_EDITS: usize = 1024;
pub const MAX_DELTA_DEPTH: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FrameEdit {
    /// Object keys, not JSON pointers. Arrays are replaced atomically.
    pub path: Vec<String>,
    /// Removal is explicit so JSON null remains a representable value.
    pub remove: bool,
    pub value: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FrameUpdate {
    Full {
        frame: Box<ServerFrame>,
    },
    Delta {
        base: String,
        result: String,
        edits: Vec<FrameEdit>,
    },
}

pub fn frame_revision(frame: &ServerFrame) -> Result<String, String> {
    frame_bounds(frame)?;
    engine_core::canonical_hash(frame)
}

fn diff<'a>(
    a: &'a Value,
    b: &'a Value,
    path: &mut Vec<&'a str>,
    edits: &mut Vec<FrameEdit>,
) -> bool {
    if edits.len() >= MAX_DELTA_EDITS || path.len() >= MAX_DELTA_DEPTH {
        return false;
    }
    if let (Value::Object(a), Value::Object(b)) = (a, b) {
        for (key, value) in a {
            if let Some(next) = b.get(key) {
                if value == next {
                    continue;
                }
                path.push(key.as_str());
                if !diff(value, next, path, edits) {
                    return false;
                }
                path.pop();
            } else {
                path.push(key.as_str());
                edits.push(FrameEdit {
                    path: path.iter().map(|&s| s.to_owned()).collect(),
                    remove: true,
                    value: Value::Null,
                });
                path.pop();
            }
            if edits.len() > MAX_DELTA_EDITS {
                return false;
            }
        }
        for (key, value) in b {
            if !a.contains_key(key) {
                path.push(key.as_str());
                edits.push(FrameEdit {
                    path: path.iter().map(|&s| s.to_owned()).collect(),
                    remove: false,
                    value: value.clone(),
                });
                path.pop();
                if edits.len() > MAX_DELTA_EDITS {
                    return false;
                }
            }
        }
    } else if a != b {
        edits.push(FrameEdit {
            path: path.iter().map(|&s| s.to_owned()).collect(),
            remove: false,
            value: b.clone(),
        });
    }
    true
}

impl FrameUpdate {
    pub fn between(base: Option<&ServerFrame>, frame: ServerFrame) -> Result<Self, String> {
        frame_bounds(&frame)?;
        let full = Self::Full {
            frame: Box::new(frame),
        };
        let Self::Full { frame } = &full else {
            unreachable!()
        };
        let Some(base) = base.filter(|base| {
            base.session == frame.session
                && base.identity == frame.identity
                && base.peer == frame.peer
                && base.generation == frame.generation
                && base.ownership_epoch == frame.ownership_epoch
                && base.checkpoint.tick <= frame.checkpoint.tick
        }) else {
            return Ok(full);
        };
        let base_val = serde_json::to_value(base).map_err(|e| e.to_string())?;
        let frame_val = serde_json::to_value(frame).map_err(|e| e.to_string())?;
        let mut edits = Vec::new();
        let mut path = Vec::with_capacity(8);
        if base_val != frame_val && !diff(&base_val, &frame_val, &mut path, &mut edits) {
            return Ok(full);
        }
        let delta = Self::Delta {
            base: frame_revision(base)?,
            result: engine_core::canonical_hash(frame)?,
            edits,
        };
        if crate::encoded_json_len(&delta)? < crate::encoded_json_len(&full)? {
            Ok(delta)
        } else {
            Ok(full)
        }
    }

    pub fn reconstruct(&self, base_frame: Option<&ServerFrame>) -> Result<ServerFrame, String> {
        if crate::encoded_json_len(self)? > MAX_STATE_BYTES + 256 {
            return Err("Replication update exceeds its byte bound".into());
        }
        match self {
            Self::Full { frame } => {
                frame_bounds(frame)?;
                Ok(*frame.clone())
            }
            Self::Delta {
                base,
                result,
                edits,
            } => {
                let source = base_frame
                    .ok_or("Delta requires a retained authoritative base; request full frame")?;
                let source_rev = frame_revision(source)?;
                if &source_rev != base || edits.len() > MAX_DELTA_EDITS {
                    return Err("Delta base mismatch or edit capacity exceeded".into());
                }
                if edits.is_empty() {
                    if &source_rev != result {
                        return Err("Delta result checksum mismatch".into());
                    }
                    return Ok(source.clone());
                }
                let mut candidate = serde_json::to_value(source).map_err(|e| e.to_string())?;
                // Bound peak candidate growth, including untrusted repeated writes.
                let mut additions = 0usize;
                let mut paths = std::collections::HashSet::with_capacity(edits.len());
                for edit in edits {
                    if edit.path.is_empty()
                        || edit.path.len() > MAX_DELTA_DEPTH
                        || !paths.insert(edit.path.as_slice())
                    {
                        return Err("Invalid or duplicate delta path".into());
                    }
                    additions = additions.saturating_add(crate::encoded_json_len(&edit.value)?);
                    if additions > MAX_STATE_BYTES {
                        return Err("Delta allocation bound exceeded".into());
                    }
                    let (key, parents) = edit.path.split_last().unwrap();
                    let mut parent = &mut candidate;
                    for key in parents {
                        parent = parent
                            .as_object_mut()
                            .and_then(|o| o.get_mut(key))
                            .ok_or("Delta parent does not exist")?;
                    }
                    let object = parent
                        .as_object_mut()
                        .ok_or("Delta parent is not an object")?;
                    if edit.remove {
                        if !edit.value.is_null() {
                            return Err("Removed delta value must be null".into());
                        }
                        object.remove(key).ok_or("Delta deletion does not exist")?;
                    } else {
                        object.insert(key.clone(), edit.value.clone());
                    }
                }
                let frame: ServerFrame =
                    serde_json::from_value(candidate).map_err(|e| e.to_string())?;
                if &frame_revision(&frame)? != result {
                    return Err("Delta result checksum mismatch".into());
                }
                Ok(frame)
            }
        }
    }
}
