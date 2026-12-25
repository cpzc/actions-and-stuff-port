//! What sampling gives: each bone's offset from its rest pose, in Bedrock's units
//! (degrees, sixteenths of a block, scale factors), keyed by lowercase bone name.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoneTransform {
    pub rotation: [f64; 3],
    pub position: [f64; 3],
    pub scale: [f64; 3],
    /// An animation turning this bone says `relative_to: {rotation: "entity"}`: the bone's
    /// rotation is taken in the entity's frame instead of on top of its parents' rotations
    /// (`Geometry::bone_matrices`). Its position still follows the parents.
    pub relative: bool,
}

impl Default for BoneTransform {
    fn default() -> Self {
        BoneTransform { rotation: [0.0; 3], position: [0.0; 3], scale: [1.0; 3], relative: false }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Pose {
    pub bones: BTreeMap<String, BoneTransform>,
    /// Where the model's root sits in the entity's frame, for `relative` bones; `None` when the
    /// model is the entity's own. An attachable sits on its wearer's item bone, and its
    /// `relative_to` rotations are in the wearer's frame.
    pub entity_root: Option<crate::geo::Mat4>,
}

impl Pose {
    pub fn bone(&self, name: &str) -> BoneTransform {
        self.bones.get(&name.to_ascii_lowercase()).copied().unwrap_or_default()
    }

    /// Between two whole poses: `b` at `t` = 0, `a` at `t` = 1, rotations turning the short way
    /// (each angle's difference wrapped into [-180, 180]).
    pub fn lerp_shortest(a: &Pose, b: &Pose, t: f64) -> Pose {
        let mut out = Pose::default();
        for k in a.bones.keys().chain(b.bones.keys()) {
            if out.bones.contains_key(k) {
                continue;
            }
            let (x, y) = (a.bones.get(k).copied().unwrap_or_default(), b.bones.get(k).copied().unwrap_or_default());
            let mut r = BoneTransform { relative: x.relative || y.relative, ..BoneTransform::default() };
            for i in 0..3 {
                let d = (y.rotation[i] - x.rotation[i] + 180.0).rem_euclid(360.0) - 180.0;
                r.rotation[i] = x.rotation[i] + d * (1.0 - t);
                r.position[i] = x.position[i] * t + y.position[i] * (1.0 - t);
                r.scale[i] = x.scale[i] * t + y.scale[i] * (1.0 - t);
            }
            out.bones.insert(k.clone(), r);
        }
        out
    }

    /// `other` laid over this pose at `weight` (for cross-fades).
    pub fn mix(&mut self, other: &Pose, weight: f64) {
        for (k, o) in &other.bones {
            let cur = self.bones.entry(k.clone()).or_default();
            cur.relative |= o.relative && weight != 0.0;
            for i in 0..3 {
                cur.rotation[i] += o.rotation[i] * weight;
                cur.position[i] += o.position[i] * weight;
                cur.scale[i] *= 1.0 + (o.scale[i] - 1.0) * weight;
            }
        }
    }
}
