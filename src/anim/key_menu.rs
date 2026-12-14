//! What the strip's right-click menu does to a clip: add, duplicate, copy, paste and delete keys.
//! Each is a function of the clip alone, so the menu, its undo step and its tests share one rule.
//!
//! Copied keys are TOML text on the system clipboard, the same text a clip file holds them as, so
//! they can be pasted into another clip, another prop or a text editor.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::anim::timeline::KeyAt;
use crate::common::skeleton::clip::{Channel, Clip, Key, Space, Track, Unit};
use crate::common::skeleton::play::{key_the_channel, KEY_ON_THE_PLAYHEAD};

/// Which channels' keys mean the same thing, so a paste between them keeps its sense.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyKind {
    /// Euler angles, in radians.
    Angles,
    /// A point or a displacement.
    Place,
    /// A weight on the first axis.
    Weight,
}

impl KeyKind {
    pub fn of(channel: &Channel) -> KeyKind {
        match channel {
            Channel::Weight { .. } => KeyKind::Weight,
            channel if channel.is_rotation() => KeyKind::Angles,
            _ => KeyKind::Place,
        }
    }
}

/// What Copy puts on the clipboard: keys timed from the first, which is at zero.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CopiedKeys {
    pub kind: KeyKind,
    /// The copied track's, since the same numbers on a track in another space or unit put a target
    /// somewhere else.
    pub space: Space,
    pub unit: Unit,
    pub keys: Vec<Key>,
}

impl CopiedKeys {
    pub fn to_text(&self) -> Option<String> {
        toml::to_string(self).ok()
    }

    pub fn from_text(text: &str) -> Option<CopiedKeys> {
        let copied: CopiedKeys = toml::from_str(text).ok()?;
        (!copied.keys.is_empty()).then_some(copied)
    }

    pub fn fits(&self, track: &Track) -> bool {
        KeyKind::of(&track.channel) == self.kind && track.space == self.space && track.unit == self.unit
    }
}

/// Timed from the earliest.
pub fn copy(clip: &Clip, track: usize, keys: &[usize]) -> Option<CopiedKeys> {
    let spec = clip.tracks.get(track)?;
    let channel = &spec.channel;
    let mut picked: Vec<Key> = keys.iter().filter_map(|key| channel.keys().get(*key).copied()).collect();
    picked.sort_by(|a, b| a.at.total_cmp(&b.at));
    let first = picked.first()?.at;
    for key in &mut picked {
        key.at -= first;
    }
    Some(CopiedKeys { kind: KeyKind::of(channel), space: spec.space, unit: spec.unit, keys: picked })
}

/// A key on `track` at `time` holding the value the track already has there.
pub fn add(clip: &mut Clip, track: usize, time: f32) -> Option<KeyAt> {
    let (length, looping) = (clip.length, clip.looping);
    let spec = clip.tracks.get_mut(track)?;
    let key = key_the_channel(&mut spec.channel, time, length, looping);
    Some(KeyAt { track, key })
}

/// The first time a grid `step` apart from `from` with no key within half a step, looking later
/// first and then earlier, inside the clip.
pub fn free_slot(keys: &[Key], from: f32, step: f32, length: f32) -> Option<f32> {
    if step <= 0.0 {
        return None;
    }
    let free = |at: f32| keys.iter().all(|key| (key.at - at).abs() >= step * 0.5 - KEY_ON_THE_PLAYHEAD);
    let steps = (length / step).ceil() as i32 + 1;
    let later = (1..=steps).map(|n| from + n as f32 * step).take_while(|at| *at <= length + KEY_ON_THE_PLAYHEAD);
    let earlier = (1..=steps).map(|n| from - n as f32 * step).take_while(|at| *at >= -KEY_ON_THE_PLAYHEAD);
    later.chain(earlier).find(|at| free(*at)).map(|at| at.clamp(0.0, length))
}

/// Where the copy landed.
pub fn duplicate(clip: &mut Clip, picked: KeyAt, step: f32) -> Option<KeyAt> {
    let length = clip.length;
    let keys = clip.tracks.get_mut(picked.track)?.channel.keys_mut();
    let mut copy = *keys.get(picked.key)?;
    copy.at = free_slot(keys, copy.at, step, length)?;
    keys.push(copy);
    keys.sort_by(|a, b| a.at.total_cmp(&b.at));
    let key = keys.iter().position(|key| key.at == copy.at)?;
    Some(KeyAt { track: picked.track, key })
}

/// Each key replaces any already at its time; keys past the clip's end are left out.
pub fn paste(clip: &mut Clip, track: usize, time: f32, copied: &CopiedKeys) -> BTreeSet<KeyAt> {
    let length = clip.length;
    let Some(spec) = clip.tracks.get_mut(track) else { return BTreeSet::new() };
    if !copied.fits(spec) {
        return BTreeSet::new();
    }
    let keys = spec.channel.keys_mut();
    let mut placed = Vec::new();
    for key in &copied.keys {
        let at = time + key.at;
        if at > length + KEY_ON_THE_PLAYHEAD {
            continue;
        }
        let at = at.clamp(0.0, length);
        keys.retain(|had| (had.at - at).abs() >= KEY_ON_THE_PLAYHEAD);
        keys.push(Key { at, ..*key });
        placed.push(at);
    }
    keys.sort_by(|a, b| a.at.total_cmp(&b.at));
    placed
        .into_iter()
        .filter_map(|at| keys.iter().position(|key| key.at == at))
        .map(|key| KeyAt { track, key })
        .collect()
}

/// Back to front per track, so one removal cannot shift another's index.
pub fn delete(clip: &mut Clip, picked: &BTreeSet<KeyAt>) {
    for (track, spec) in clip.tracks.iter_mut().enumerate() {
        let doomed: Vec<usize> = picked.iter().filter(|key| key.track == track).map(|key| key.key).collect();
        if !doomed.is_empty() {
            spec.channel.remove_keys(&doomed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::skeleton::clip::{Axis, Track};
    use crate::common::skeleton::Interpolation;

    fn a_clip() -> Clip {
        let key = |at: f32, x: f32| Key::all(at, [x, 0.0, 0.0], Interpolation::Linear);
        Clip {
            length: 1.0,
            tracks: vec![
                Track::of(Channel::Rotation { bone: "spine".into(), keys: vec![key(0.0, 0.1), key(0.5, 0.2)] }),
                Track::of(Channel::Weapon { keys: vec![key(0.2, 1.0)], turn: Default::default() }),
            ],
            ..Clip::default()
        }
    }

    fn times(clip: &Clip, track: usize) -> Vec<f32> {
        clip.tracks[track].channel.key_times()
    }

    /// Fails if a duplicate lands on a key, or is not where the selection is told it is.
    #[test]
    fn a_duplicate_takes_the_next_free_slot() {
        let mut clip = a_clip();
        let landed = duplicate(&mut clip, KeyAt { track: 0, key: 0 }, 0.25).unwrap();
        assert_eq!(times(&clip, 0), vec![0.0, 0.25, 0.5]);
        assert_eq!(landed, KeyAt { track: 0, key: 1 });

        let landed = duplicate(&mut clip, KeyAt { track: 0, key: 0 }, 0.25).unwrap();
        assert_eq!(times(&clip, 0), vec![0.0, 0.25, 0.5, 0.75], "past the keys already there");
        assert_eq!(landed, KeyAt { track: 0, key: 3 });

        let landed = duplicate(&mut clip, KeyAt { track: 0, key: 3 }, 0.25).unwrap();
        assert_eq!(times(&clip, 0), vec![0.0, 0.25, 0.5, 0.75, 1.0], "up to the end");
        assert_eq!(landed.key, 4);
        assert!(duplicate(&mut clip, landed, 0.25).is_none(), "no free slot left");
    }

    /// Fails if a copy does not come back as the same keys, or pastes into a track of another kind.
    #[test]
    fn copied_keys_survive_the_clipboard_and_paste_where_they_fit() {
        let clip = a_clip();
        let copied = copy(&clip, 0, &[1, 0]).unwrap();
        assert_eq!(copied.keys.iter().map(|key| key.at).collect::<Vec<_>>(), vec![0.0, 0.5]);
        let text = copied.to_text().unwrap();
        let back = CopiedKeys::from_text(&text).unwrap();
        assert_eq!(back, copied, "{text}");
        assert!(CopiedKeys::from_text("not keys").is_none());

        let mut pasted = clip.clone();
        assert!(paste(&mut pasted, 1, 0.0, &back).is_empty(), "angles do not paste onto a place");
        assert_eq!(pasted, clip);

        let landed = paste(&mut pasted, 0, 0.5, &back);
        assert_eq!(times(&pasted, 0), vec![0.0, 0.5, 1.0], "the key at 0.5 replaced, one added at the end");
        assert_eq!(landed, [KeyAt { track: 0, key: 1 }, KeyAt { track: 0, key: 2 }].into());
        assert_eq!(pasted.tracks[0].channel.keys()[1].to[0], Axis::Value(0.1), "replaced by the first copied key");

        let mut pasted = clip.clone();
        let landed = paste(&mut pasted, 0, 0.75, &back);
        assert_eq!(times(&pasted, 0), vec![0.0, 0.5, 0.75], "the key past the end is left out");
        assert_eq!(landed, [KeyAt { track: 0, key: 2 }].into());
    }

    #[test]
    fn delete_takes_every_picked_key_on_every_track() {
        let mut clip = a_clip();
        delete(&mut clip, &[KeyAt { track: 0, key: 0 }, KeyAt { track: 1, key: 0 }].into());
        assert_eq!(times(&clip, 0), vec![0.5]);
        assert!(times(&clip, 1).is_empty());
    }

    #[test]
    fn a_key_added_holds_what_the_track_had_there() {
        let mut clip = a_clip();
        let landed = add(&mut clip, 0, 0.25).unwrap();
        assert_eq!(landed, KeyAt { track: 0, key: 1 });
        let Axis::Value(x) = clip.tracks[0].channel.keys()[1].to[0] else { panic!("keyed") };
        assert!((x - 0.15).abs() < 1e-5, "{x}");
    }
}
