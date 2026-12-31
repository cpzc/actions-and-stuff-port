//! Bedrock geometry (`minecraft:geometry`, formats 1.8 to 1.21): bones, cubes, box and
//! per-face UVs, posed by a [`Pose`] into textured quads.
//!
//! Output space is Blockbench's view of a Bedrock model, in pixels (16 to a block): Bedrock's x
//! is mirrored (x becomes -x) and rotations about x and y change sign, so that the result is a
//! right-handed space with +y up. Rotations apply in Blockbench's `ZYX` Euler order (x first,
//! then y, then z). Box UVs follow Blockbench's layout, so models look as they do there.

use crate::json::Value as Json;
use crate::pose::Pose;
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub struct Face {
    /// `[u0, v0, u1, v1]` in texture pixels; u1 < u0 or v1 < v0 flips the face's texture.
    pub uv: [f32; 4],
    /// `uv_rotation` 90 or 270 left over after a 180 is folded into `uv`: the picture turns a
    /// quarter clockwise (1) or counter-clockwise (3). A rectangle can't hold that, so the
    /// corners are turned instead when the face is meshed.
    pub quarter: u8,
}

#[derive(Clone, Debug, Default)]
pub struct Cube {
    /// Corners in Blockbench space, inflate applied.
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub pivot: [f32; 3],
    /// Degrees, already in Blockbench's sign convention.
    pub rotation: [f32; 3],
    /// `rotation` about `pivot`, worked out once.
    pub turn: Option<Mat4>,
    /// north, east, south, west, up, down.
    pub faces: [Option<Face>; 6],
}

/// A flat textured plate on a bone (`texture_meshes`, format 1.16+). A&S builds its held items
/// and armour plates out of these: one quad per texture, stacked a few hundredths of a pixel
/// apart in z to fake thickness.
#[derive(Clone, Debug, Default)]
pub struct TextureMesh {
    /// Short texture name in the client entity / attachable (`default`).
    pub texture: String,
    /// Where the texture-space pivot lands in bone space, model pixels (y as written, see
    /// `texture_meshes`).
    pub position: [f32; 3],
    /// Pivot in texture space (texels from the texture's corner).
    pub local_pivot: [f32; 3],
    /// Degrees, Blockbench's sign convention.
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

#[derive(Clone, Debug, Default)]
pub struct Bone {
    pub name: String,
    /// Lowercased, as Bedrock animations name bones case-insensitively.
    pub key: String,
    pub parent: Option<usize>,
    pub pivot: [f32; 3],
    pub rotation: [f32; 3],
    /// Molang that names the bone of the wearer this bone follows (attachables).
    pub binding: Option<String>,
    pub cubes: Vec<Cube>,
    /// Its cubes have negative sizes: their faces look inward (A&S's rims, seen only where they
    /// stick out from behind the model).
    pub inside_out: bool,
    pub texture_meshes: Vec<TextureMesh>,
}

#[derive(Clone, Debug, Default)]
pub struct Geometry {
    pub id: String,
    pub texture_width: f32,
    pub texture_height: f32,
    pub bones: Vec<Bone>,
    pub by_key: HashMap<String, usize>,
    /// Lowercase name to its bone, place and turn (model pixels, degrees).
    pub locators: HashMap<String, (usize, [f32; 3], [f32; 3])>,
}

pub const NORTH: usize = 0;
pub const EAST: usize = 1;
pub const SOUTH: usize = 2;
pub const WEST: usize = 3;
pub const UP: usize = 4;
pub const DOWN: usize = 5;
const FACE_NAMES: [&str; 6] = ["north", "east", "south", "west", "up", "down"];

fn v3(j: Option<&Json>) -> Option<[f32; 3]> {
    let a = j?.as_array()?;
    Some([
        a.first()?.as_f64()? as f32,
        a.get(1)?.as_f64()? as f32,
        a.get(2)?.as_f64()? as f32,
    ])
}

fn v2(j: Option<&Json>) -> Option<[f32; 2]> {
    let a = j?.as_array()?;
    Some([a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32])
}

/// Blockbench's box UV layout for a cube of `size` at `(u, v)`.
fn box_faces(u: f32, v: f32, size: [f32; 3], mirror: bool) -> [Option<Face>; 6] {
    // Box UV uses whole pixels for the strip sizes, as Bedrock and Blockbench do.
    let (w, h, d) = (size[0].floor(), size[1].floor(), size[2].floor());
    let rect = |fu: f32, fv: f32, su: f32, sv: f32| Some(Face { uv: [u + fu, v + fv, u + fu + su, v + fv + sv], quarter: 0 });
    let mut f: [Option<Face>; 6] = Default::default();
    f[EAST] = rect(0.0, d, d, h);
    f[WEST] = rect(d + w, d, d, h);
    f[UP] = rect(d + w, d, -w, -d);
    f[DOWN] = rect(d + 2.0 * w, 0.0, -w, d);
    f[SOUTH] = rect(2.0 * d + w, d, w, h);
    f[NORTH] = rect(d, d, w, h);
    if mirror {
        f.swap(EAST, WEST);
        for face in f.iter_mut().flatten() {
            face.uv.swap(0, 2);
        }
    }
    f
}

fn parse_cube(c: &Json, bone_mirror: bool) -> Option<Cube> {
    let origin = v3(c.get("origin"))?;
    let size = v3(c.get("size"))?;
    let inflate = c.get("inflate").and_then(Json::as_f64).unwrap_or(0.0) as f32;
    let mirror = c.get("mirror").and_then(Json::as_bool).unwrap_or(bone_mirror);
    let faces = match c.get("uv") {
        Some(Json::Array(_)) => {
            let uv = v2(c.get("uv")).unwrap_or([0.0, 0.0]);
            box_faces(uv[0], uv[1], size, mirror)
        }
        Some(Json::Object(m)) => {
            let mut f: [Option<Face>; 6] = Default::default();
            for (i, name) in FACE_NAMES.iter().enumerate() {
                let Some(face) = m.get(name) else { continue };
                let Some(uv) = v2(face.get("uv")) else { continue };
                let s = v2(face.get("uv_size")).unwrap_or([0.0, 0.0]);
                // `uv_rotation` turns the face's picture clockwise in quarter turns (A&S uses
                // 90, 180 and 270 on ~22,000 faces). The half turn swaps the rectangle's
                // corners; a remaining quarter turn is done on the face's corners in `mesh`.
                let turns = face.get("uv_rotation").and_then(Json::as_f64).map(|r| ((r / 90.0).round() as i64).rem_euclid(4) as u8).unwrap_or(0);
                let half = turns >= 2;
                f[i] = Some(Face {
                    uv: if half { [uv[0] + s[0], uv[1] + s[1], uv[0], uv[1]] } else { [uv[0], uv[1], uv[0] + s[0], uv[1] + s[1]] },
                    quarter: turns % 2,
                });
            }
            f
        }
        _ => box_faces(0.0, 0.0, size, mirror),
    };
    // Bedrock x runs the other way: [x, x + w] becomes [-(x + w), -x].
    let from = [-(origin[0] + size[0]) - inflate, origin[1] - inflate, origin[2] - inflate];
    let to = [-origin[0] + inflate, origin[1] + size[1] + inflate, origin[2] + size[2] + inflate];
    // A negative size turns the box inside out, and its negative inflate makes it larger: as
    // written, since that is how A&S makes its rims.
    let p = v3(c.get("pivot")).unwrap_or([0.0; 3]);
    let r = v3(c.get("rotation")).unwrap_or([0.0; 3]);
    let (pivot, rotation) = ([-p[0], p[1], p[2]], [-r[0], -r[1], r[2]]);
    let turn = (rotation != [0.0; 3]).then(|| Mat4::euler_zyx(rotation));
    Some(Cube { from, to, pivot, rotation, turn, faces })
}

impl Geometry {
    fn parse_one(id: &str, desc: Option<&Json>, bones: Option<&Json>, legacy: &Json) -> Geometry {
        let num = |k: &str| {
            desc.and_then(|d| d.get(k))
                .or_else(|| legacy.get(k))
                .and_then(Json::as_f64)
                .map(|n| n as f32)
        };
        let mut g = Geometry {
            id: id.to_string(),
            texture_width: num("texture_width").unwrap_or(64.0),
            texture_height: num("texture_height").unwrap_or(64.0),
            ..Default::default()
        };
        let mut parents = Vec::new();
        for b in bones.and_then(Json::as_array).into_iter().flatten() {
            let Some(name) = b.get("name").and_then(Json::as_str) else { continue };
            let mirror = b.get("mirror").and_then(Json::as_bool).unwrap_or(false);
            let p = v3(b.get("pivot")).unwrap_or([0.0; 3]);
            let r = v3(b.get("rotation")).unwrap_or([0.0; 3]);
            let cubes: Vec<Cube> = b
                .get("cubes")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| parse_cube(c, mirror))
                .collect();
            parents.push(b.get("parent").and_then(Json::as_str).map(str::to_ascii_lowercase));
            let key = name.to_ascii_lowercase();
            let texture_meshes = b
                .get("texture_meshes")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .filter_map(|m| {
                    let p = v3(m.get("position")).unwrap_or([0.0; 3]);
                    let r = v3(m.get("rotation")).unwrap_or([0.0; 3]);
                    let lp = v3(m.get("local_pivot")).unwrap_or([0.0; 3]);
                    let s = v3(m.get("scale")).unwrap_or([1.0; 3]);
                    Some(TextureMesh {
                        texture: m.get("texture").and_then(Json::as_str).unwrap_or("default").to_string(),
                        position: [-p[0], p[1], p[2]],
                        local_pivot: [-lp[0], lp[1], lp[2]],
                        rotation: [-r[0], -r[1], r[2]],
                        scale: s,
                    })
                })
                .collect();
            for (name, l) in b.get("locators").and_then(Json::as_object).into_iter().flat_map(|m| m.iter()) {
                let at = v3(Some(l)).or_else(|| v3(l.get("offset"))).unwrap_or([0.0; 3]);
                let r = v3(l.get("rotation")).unwrap_or([0.0; 3]);
                g.locators.insert(name.to_ascii_lowercase(), (g.bones.len(), [-at[0], at[1], at[2]], [-r[0], -r[1], r[2]]));
            }
            g.by_key.insert(key.clone(), g.bones.len());
            g.bones.push(Bone {
                name: name.to_string(),
                key,
                parent: None,
                pivot: [-p[0], p[1], p[2]],
                rotation: [-r[0], -r[1], r[2]],
                binding: b.get("binding").and_then(Json::as_str).map(str::to_string),
                inside_out: cubes.iter().any(|c| (0..3).filter(|&i| c.from[i] > c.to[i] + 1e-4).count() % 2 == 1),
                cubes,
                texture_meshes,
            });
        }
        for (i, p) in parents.into_iter().enumerate() {
            g.bones[i].parent = p.and_then(|p| g.by_key.get(&p).copied()).filter(|&p| p != i);
        }
        g
    }

    /// Every geometry in one model file, old (`"geometry.x": {...}`) and new
    /// (`"minecraft:geometry": [...]`) formats.
    pub fn parse_file(j: &Json) -> Vec<Geometry> {
        let mut out = Vec::new();
        if let Some(list) = j.get("minecraft:geometry").and_then(Json::as_array) {
            for g in list {
                let desc = g.get("description");
                let Some(id) = desc.and_then(|d| d.get("identifier")).and_then(Json::as_str) else { continue };
                out.push(Geometry::parse_one(id, desc, g.get("bones"), g));
            }
        } else if let Some(m) = j.as_object() {
            for (k, g) in m.iter() {
                if !k.starts_with("geometry.") {
                    continue;
                }
                // `geometry.child:geometry.parent` inheritance is rare in A&S; keep the child's name.
                let id = k.split(':').next().unwrap_or(k);
                out.push(Geometry::parse_one(id, None, g.get("bones"), g));
            }
        }
        out
    }

    /// Locator `key`'s frame in model pixels, from the posed bones' matrices.
    pub fn locator(&self, mats: &[Mat4], key: &str) -> Option<Mat4> {
        let (bone, at, rot) = self.locators.get(key)?;
        Some(mats.get(*bone)?.mul(&Mat4::translate(*at)).mul(&Mat4::euler_zyx(*rot)))
    }

    /// Each bone's model matrix in Blockbench pixel space, for `pose`, parents before children.
    pub fn bone_matrices(&self, pose: &Pose) -> Vec<Mat4> {
        let mut out: Vec<Mat4> = Vec::with_capacity(self.bones.len());
        let mut done = vec![false; self.bones.len()];
        // `relative_to` bones need the entity's frame and its way back (only when there are any).
        let ent = pose.bones.values().any(|t| t.relative).then(|| {
            let e = pose.entity_root.unwrap_or(Mat4::IDENTITY);
            (e, e.inverse_affine())
        });
        fn solve(g: &Geometry, pose: &Pose, ent: Option<(Mat4, Mat4)>, i: usize, out: &mut Vec<Mat4>, done: &mut Vec<bool>, depth: u32) {
            if done[i] {
                return;
            }
            let b = &g.bones[i];
            let parent = match b.parent {
                Some(p) if depth < 64 => {
                    solve(g, pose, ent, p, out, done, depth + 1);
                    out[p]
                }
                _ => Mat4::IDENTITY,
            };
            let t = pose.bones.get(&b.key);
            let (anim_rot, anim_pos, anim_scale) = match t {
                Some(t) => (
                    [-t.rotation[0] as f32, -t.rotation[1] as f32, t.rotation[2] as f32],
                    [-t.position[0] as f32, t.position[1] as f32, t.position[2] as f32],
                    [t.scale[0] as f32, t.scale[1] as f32, t.scale[2] as f32],
                ),
                None => ([0.0; 3], [0.0; 3], [1.0; 3]),
            };
            let rot = [
                b.rotation[0] + anim_rot[0],
                b.rotation[1] + anim_rot[1],
                b.rotation[2] + anim_rot[2],
            ];
            if out.len() <= i {
                out.resize(g.bones.len(), Mat4::IDENTITY);
            }
            out[i] = match (t.is_some_and(|t| t.relative), ent) {
                // `relative_to: {rotation: "entity"}`: the parents still carry the pivot, but the
                // bone's turn is its own in the entity's frame, and their scale is lost with their
                // turn (A&S gives such a bone its parent's scale again: a torch's flame, a baby
                // husk's head). One under a part scaled to nothing stays hidden.
                (true, Some((e, e_inv))) => {
                    let up = e.mul(&parent);
                    let at = up.point(add(anim_pos, b.pivot));
                    let s = if parent.axis_scales().iter().all(|s| *s < 1e-6) { [0.0; 3] } else { e.axis_scales() };
                    let world = Mat4::translate(at)
                        .mul(&Mat4::euler_zyx(rot))
                        .mul(&Mat4::scale([s[0] * anim_scale[0], s[1] * anim_scale[1], s[2] * anim_scale[2]]))
                        .mul(&Mat4::translate(neg(b.pivot)));
                    e_inv.mul(&world)
                }
                _ => {
                    let local = Mat4::translate(add(anim_pos, b.pivot))
                        .mul(&Mat4::euler_zyx(rot))
                        .mul(&Mat4::scale(anim_scale))
                        .mul(&Mat4::translate(neg(b.pivot)));
                    parent.mul(&local)
                }
            };
            done[i] = true;
        }
        out.resize(self.bones.len(), Mat4::IDENTITY);
        for i in 0..self.bones.len() {
            solve(self, pose, ent, i, &mut out, &mut done, 0);
        }
        out
    }

    /// The posed model's quads, each with corners in a model face's order (top left, bottom left,
    /// bottom right, top right, seen from outside) in Blockbench pixel space, and its UV rectangle
    /// in texture pixels. Bones the pose hides with a zero scale still emit (degenerate) quads.
    pub fn mesh(&self, pose: &Pose, emit: impl FnMut(usize, [[f32; 3]; 4], [f32; 4])) {
        let mats = self.bone_matrices(pose);
        self.mesh_each(&mats, |_| false, |p| p, emit);
    }

    /// `mesh` with the bone matrices already worked out (`bone_matrices`), leaving out the
    /// bones `skip` names and those scaled to nothing (A&S hides parts by scaling them to 0;
    /// their faces would be points).
    pub fn mesh_with(&self, mats: &[Mat4], skip: impl Fn(usize) -> bool, emit: impl FnMut(usize, [[f32; 3]; 4], [f32; 4])) {
        self.mesh_placed(mats, skip, |p| p, emit);
    }

    /// `mesh_with` with every corner put through `place`, once for the faces that share it.
    pub fn mesh_placed(&self, mats: &[Mat4], skip: impl Fn(usize) -> bool, place: impl Fn([f32; 3]) -> [f32; 3], emit: impl FnMut(usize, [[f32; 3]; 4], [f32; 4])) {
        self.mesh_each(mats, |bi| {
            let m = &mats[bi].0;
            skip(bi) || (0..3).all(|c| m[c][0].abs() < 1e-6 && m[c][1].abs() < 1e-6 && m[c][2].abs() < 1e-6)
        }, place, emit);
    }

    fn mesh_each(&self, mats: &[Mat4], skip: impl Fn(usize) -> bool, place: impl Fn([f32; 3]) -> [f32; 3], mut emit: impl FnMut(usize, [[f32; 3]; 4], [f32; 4])) {
        // A face's corners by whether each lies at `to` along x (1), y (2) and z (4).
        const CORNERS: [[usize; 4]; 6] = {
            let mut c = [[0; 4]; 6];
            c[NORTH] = [3, 1, 0, 2];
            c[SOUTH] = [6, 4, 5, 7];
            c[EAST] = [7, 5, 1, 3];
            c[WEST] = [2, 0, 4, 6];
            c[UP] = [2, 6, 7, 3];
            c[DOWN] = [4, 0, 1, 5];
            c
        };
        for (bi, b) in self.bones.iter().enumerate() {
            if b.cubes.is_empty() || skip(bi) {
                continue;
            }
            for c in &b.cubes {
                let m = match &c.turn {
                    None => mats[bi],
                    Some(turn) => mats[bi]
                        .mul(&Mat4::translate(c.pivot))
                        .mul(turn)
                        .mul(&Mat4::translate(neg(c.pivot))),
                };
                let (f, t) = (c.from, c.to);
                let at: [[f32; 3]; 8] = std::array::from_fn(|i| {
                    let side = |k: usize| if i >> k & 1 == 1 { t[k] } else { f[k] };
                    place(m.point([side(0), side(1), side(2)]))
                });
                for (fi, face) in c.faces.iter().enumerate() {
                    let Some(face) = face else { continue };
                    let q = CORNERS[fi];
                    // A quarter turn clockwise: each corner shows the texture corner the one
                    // after it would (Blockbench's `updateUV`: top left takes bottom left's UV).
                    let q = if face.quarter == 1 { [q[3], q[0], q[1], q[2]] } else { q };
                    emit(bi, q.map(|i| at[i]), face.uv);
                }
            }
        }
    }
}

impl Geometry {
    /// The posed texture meshes: one quad each, with corners in a model face's order, the full
    /// texture's UV rectangle in texture pixels, and the short texture name the mesh asks for.
    pub fn texture_meshes(&self, pose: &Pose, emit: impl FnMut(usize, [[f32; 3]; 4], [f32; 4], &str, [f32; 3])) {
        self.texture_meshes_with(&self.bone_matrices(pose), emit);
    }

    /// `texture_meshes` with the bone matrices already worked out (`bone_matrices`).
    pub fn texture_meshes_with(&self, mats: &[Mat4], mut emit: impl FnMut(usize, [[f32; 3]; 4], [f32; 4], &str, [f32; 3])) {
        let (w, h) = (self.texture_width, self.texture_height);
        for (bi, b) in self.bones.iter().enumerate() {
            for m in &b.texture_meshes {
                // Bedrock lays the sprite in its texture space with u along x and v along z, the
                // texel corner (0, 0) at `local_pivot`, rotates it by `rotation` and puts the pivot
                // at `position`, whose y counts downwards. Checked against A&S's swords and tools
                // (`[-90, 0, -45]` at `[-11.31, -11.31, 0.5]`): the handle lands on the hand bone
                // and the blade stands up along the item's +y, like its cube-built items. The y
                // flips about the bone's pivot: A&S's loaded crossbow arrow (pivot y 11.75) only
                // lands on the crossbow that way; at pivot 0 (every tool) it is the same thing.
                let lp = m.local_pivot;
                let y = 2.0 * b.pivot[1] - m.position[1];
                let quad = mats[bi]
                    .mul(&Mat4::translate([m.position[0], y, m.position[2]]))
                    .mul(&Mat4::euler_zyx(m.rotation))
                    .mul(&Mat4::scale(m.scale));
                // Engine space mirrors x.
                let t = |u: f32, v: f32| [-u - lp[0], -lp[1], v - lp[2]];
                // Corners in a model face's order: top-left, bottom-left, bottom-right, top-right.
                let q = [t(0.0, 0.0), t(0.0, h), t(w, h), t(w, 0.0)];
                // Bedrock makes the sprite one unit thick, from its plane towards its front: A&S
                // puts tools at depth 0.5 and thickens their outlines about 0.
                let (o, d) = (quad.point([0.0; 3]), quad.point([0.0, -1.0, 0.0]));
                emit(bi, q.map(|p| quad.point(p)), [0.0, 0.0, w, h], &m.texture, [0, 1, 2].map(|k| d[k] - o[k]));
            }
        }
    }
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn neg(a: [f32; 3]) -> [f32; 3] {
    [-a[0], -a[1], -a[2]]
}

/// A 4x4 matrix, column-major (`m[col][row]`), acting on column vectors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat4(pub [[f32; 4]; 4]);

impl Mat4 {
    pub const IDENTITY: Mat4 = Mat4([[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]);

    pub fn translate(t: [f32; 3]) -> Mat4 {
        let mut m = Self::IDENTITY;
        m.0[3] = [t[0], t[1], t[2], 1.0];
        m
    }
    pub fn scale(s: [f32; 3]) -> Mat4 {
        let mut m = Self::IDENTITY;
        m.0[0][0] = s[0];
        m.0[1][1] = s[1];
        m.0[2][2] = s[2];
        m
    }
    fn rot_x(deg: f32) -> Mat4 {
        let (s, c) = deg.to_radians().sin_cos();
        Mat4([[1.0, 0.0, 0.0, 0.0], [0.0, c, s, 0.0], [0.0, -s, c, 0.0], [0.0, 0.0, 0.0, 1.0]])
    }
    fn rot_y(deg: f32) -> Mat4 {
        let (s, c) = deg.to_radians().sin_cos();
        Mat4([[c, 0.0, -s, 0.0], [0.0, 1.0, 0.0, 0.0], [s, 0.0, c, 0.0], [0.0, 0.0, 0.0, 1.0]])
    }
    fn rot_z(deg: f32) -> Mat4 {
        let (s, c) = deg.to_radians().sin_cos();
        Mat4([[c, s, 0.0, 0.0], [-s, c, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]])
    }
    /// Rz · Ry · Rx: x is applied first (three.js / Blockbench order `ZYX`).
    pub fn euler_zyx(r: [f32; 3]) -> Mat4 {
        if r == [0.0; 3] {
            return Self::IDENTITY;
        }
        Self::rot_z(r[2]).mul(&Self::rot_y(r[1])).mul(&Self::rot_x(r[0]))
    }
    pub fn mul(&self, o: &Mat4) -> Mat4 {
        let mut r = [[0.0f32; 4]; 4];
        for (c, col) in r.iter_mut().enumerate() {
            for (row, v) in col.iter_mut().enumerate() {
                *v = (0..4).map(|k| self.0[k][row] * o.0[c][k]).sum();
            }
        }
        Mat4(r)
    }
    /// The length of each axis column: the scale this matrix applies along its own x, y, z.
    pub fn axis_scales(&self) -> [f32; 3] {
        let m = &self.0;
        [0, 1, 2].map(|c| (m[c][0] * m[c][0] + m[c][1] * m[c][1] + m[c][2] * m[c][2]).sqrt())
    }
    /// The inverse of an affine matrix (rotation, scale, translation); identity when singular.
    pub fn inverse_affine(&self) -> Mat4 {
        let m = &self.0;
        // a[row][col] of the 3x3 part.
        let a = |r: usize, c: usize| m[c][r];
        let det = a(0, 0) * (a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1)) - a(0, 1) * (a(1, 0) * a(2, 2) - a(1, 2) * a(2, 0))
            + a(0, 2) * (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0));
        if det.abs() < 1e-12 {
            return Mat4::IDENTITY;
        }
        let inv = |r: usize, c: usize| {
            // Cofactor of (c, r) over det (the adjugate is the cofactors transposed).
            let (r0, r1) = match c { 0 => (1, 2), 1 => (0, 2), _ => (0, 1) };
            let (c0, c1) = match r { 0 => (1, 2), 1 => (0, 2), _ => (0, 1) };
            let minor = a(r0, c0) * a(r1, c1) - a(r0, c1) * a(r1, c0);
            let sign = if (r + c) % 2 == 0 { 1.0 } else { -1.0 };
            sign * minor / det
        };
        let mut out = Mat4::IDENTITY;
        for c in 0..3 {
            for r in 0..3 {
                out.0[c][r] = inv(r, c);
            }
        }
        let t = [m[3][0], m[3][1], m[3][2]];
        for r in 0..3 {
            let v = -(out.0[0][r] * t[0] + out.0[1][r] * t[1] + out.0[2][r] * t[2]);
            out.0[3][r] = v;
        }
        out
    }
    pub fn point(&self, p: [f32; 3]) -> [f32; 3] {
        let m = &self.0;
        [
            m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
            m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
            m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sprites_are_thick_about_the_bone() {
        let j = crate::json::from_str(
            r#"{"format_version":"1.16.0","minecraft:geometry":[{"description":{"identifier":"geometry.s","texture_width":16,"texture_height":16},
            "bones":[{"name":"sword","pivot":[0,0,0],"texture_meshes":[{"texture":"default","position":[-11.31,-11.31,0.5],"rotation":[-90,0,-45]}]}]}]}"#,
        )
        .unwrap();
        let mut n = 0;
        Geometry::parse_file(&j)[0].texture_meshes(&Pose::default(), |_, c, _, _, d| {
            n += 1;
            for p in c {
                assert!((p[2] - 0.5).abs() < 1e-3 && (p[2] + d[2] + 0.5).abs() < 1e-3, "{p:?} {d:?}");
            }
            // Towards the front: down, then right.
            let (a, b) = (add(c[1], neg(c[0])), add(c[3], neg(c[0])));
            let f = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
            assert!(f[2] * d[2] > 0.0);
        });
        assert_eq!(n, 1);
    }

    #[test]
    fn box_uv_and_flip() {
        let j = crate::json::from_str(
            r#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.t","texture_width":64,"texture_height":32},
            "bones":[{"name":"Body","pivot":[0,24,0],"cubes":[{"origin":[2,0,-1],"size":[4,6,2],"uv":[10,20]}]},
                     {"name":"arm","parent":"body","pivot":[5,22,0],"rotation":[0,0,90]}]}]}"#,
        )
        .unwrap();
        let g = &Geometry::parse_file(&j)[0];
        assert_eq!(g.texture_height, 32.0);
        assert_eq!(g.bones[1].parent, Some(0));
        let c = &g.bones[0].cubes[0];
        assert_eq!((c.from, c.to), ([-6.0, 0.0, -1.0], [-2.0, 6.0, 1.0]));
        assert_eq!(c.faces[NORTH].as_ref().unwrap().uv, [12.0, 22.0, 16.0, 28.0]);
        assert_eq!(c.faces[UP].as_ref().unwrap().uv, [16.0, 22.0, 12.0, 20.0]);
        let mut n = 0;
        g.mesh(&Pose::default(), |_, _, _| n += 1);
        assert_eq!(n, 6);
    }

    #[test]
    fn negative_sizes_face_inward() {
        let j = crate::json::from_str(
            r#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.n"},
            "bones":[{"name":"rim","cubes":[{"origin":[4,8,4],"size":[-8,-8,-8],"inflate":-0.5,"uv":[0,0]}]},
                     {"name":"box","cubes":[{"origin":[-4,0,-4],"size":[8,8,8],"uv":[0,0]}]}]}]}"#,
        )
        .unwrap();
        let g = &Geometry::parse_file(&j)[0];
        assert!(g.bones[0].inside_out && !g.bones[1].inside_out);
        g.mesh(&Pose::default(), |b, q, _| {
            let d = |i: usize| [0, 1, 2].map(|k| q[i][k] - q[0][k]);
            let (a, c) = (d(1), d(3));
            let n = [a[1] * c[2] - a[2] * c[1], a[2] * c[0] - a[0] * c[2], a[0] * c[1] - a[1] * c[0]];
            let out: f32 = (0..3).map(|k| n[k] * (q[0][k] + q[2][k] - if k == 1 { 8.0 } else { 0.0 })).sum();
            assert_eq!(out < 0.0, b == 0);
            // The rim is half a pixel larger all round.
            assert!(q.iter().flatten().any(|v| (v.abs() - if b == 0 { 4.5 } else { 4.0 }).abs() < 1e-5));
        });
    }

    #[test]
    fn uv_rotation_quarter_turns() {
        let j = crate::json::from_str(
            r#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.r"},
            "bones":[{"name":"b","pivot":[0,0,0],"cubes":[
              {"origin":[0,0,0],"size":[1,1,1],"uv":{"north":{"uv":[0,0],"uv_size":[2,4]}}},
              {"origin":[0,0,0],"size":[1,1,1],"uv":{"north":{"uv":[0,0],"uv_size":[2,4],"uv_rotation":90}}},
              {"origin":[0,0,0],"size":[1,1,1],"uv":{"north":{"uv":[0,0],"uv_size":[2,4],"uv_rotation":180}}},
              {"origin":[0,0,0],"size":[1,1,1],"uv":{"north":{"uv":[0,0],"uv_size":[2,4],"uv_rotation":270}}}]}]}]}"#,
        )
        .unwrap();
        let g = &Geometry::parse_file(&j)[0];
        let f = |i: usize| g.bones[0].cubes[i].faces[NORTH].clone().unwrap();
        assert_eq!((f(0).uv, f(0).quarter), ([0.0, 0.0, 2.0, 4.0], 0));
        assert_eq!((f(1).uv, f(1).quarter), ([0.0, 0.0, 2.0, 4.0], 1));
        assert_eq!((f(2).uv, f(2).quarter), ([2.0, 4.0, 0.0, 0.0], 0));
        assert_eq!((f(3).uv, f(3).quarter), ([2.0, 4.0, 0.0, 0.0], 1));
        let mut quads = Vec::new();
        g.mesh(&Pose::default(), |_, q, _| quads.push(q));
        // A quarter turn starts the corners one later: the face's top left gets bottom left's UV.
        assert_eq!(quads[1][1], quads[0][0]);
        assert_eq!(quads[1][0], quads[0][3]);
    }

    #[test]
    fn relative_to_entity_rotation() {
        use crate::pose::BoneTransform;
        let j = crate::json::from_str(
            r#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.rel"},
            "bones":[{"name":"body","pivot":[0,0,0]},
                     {"name":"head","parent":"body","pivot":[0,10,0],"cubes":[{"origin":[-1,10,-1],"size":[2,2,2],"uv":[0,0]}]}]}]}"#,
        )
        .unwrap();
        let g = &Geometry::parse_file(&j)[0];
        let (body, head) = (g.by_key["body"], g.by_key["head"]);
        let near = |a: [f32; 3], b: [f32; 3]| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-4);
        let mut pose = Pose::default();
        pose.bones.insert("body".into(), BoneTransform { rotation: [90.0, 0.0, 0.0], ..Default::default() });
        pose.bones.insert("head".into(), BoneTransform { rotation: [0.0, 30.0, 0.0], ..Default::default() });
        // Stacked: the head lies over with the body.
        let m = g.bone_matrices(&pose);
        let pivot = m[body].point([0.0, 10.0, 0.0]);
        assert!(!near(m[head].point([0.0, 11.0, 0.0]), [pivot[0], pivot[1] + 1.0, pivot[2]]));
        // Relative to the entity: the pivot still follows the body, but the head stands upright
        // and turns only by its own 30 degrees.
        pose.bones.get_mut("head").unwrap().relative = true;
        let m = g.bone_matrices(&pose);
        assert!(near(m[head].point([0.0, 10.0, 0.0]), pivot));
        assert!(near(m[head].point([0.0, 11.0, 0.0]), [pivot[0], pivot[1] + 1.0, pivot[2]]));
        let ahead = Mat4::euler_zyx([0.0, -30.0, 0.0]).point([0.0, 0.0, 1.0]);
        assert!(near(m[head].point([0.0, 10.0, 1.0]), [pivot[0] + ahead[0], pivot[1] + ahead[1], pivot[2] + ahead[2]]));
        // A model on another one (an attachable): upright in the wearer's frame, not its own.
        let root = Mat4::translate([3.0, 4.0, 5.0]).mul(&Mat4::euler_zyx([0.0, 0.0, 70.0]));
        pose.entity_root = Some(root);
        let m = g.bone_matrices(&pose);
        let p = root.mul(&m[head]);
        let pv = p.point([0.0, 10.0, 0.0]);
        assert!(near(p.point([0.0, 11.0, 0.0]), [pv[0], pv[1] + 1.0, pv[2]]));
        assert!(near(pv, root.mul(&m[body]).point([0.0, 10.0, 0.0])));
        // A parent's scale moves the pivot, not the size.
        pose.entity_root = None;
        pose.bones.get_mut("body").unwrap().scale = [3.0; 3];
        let m = g.bone_matrices(&pose);
        let (a, b) = (m[head].point([0.0, 10.0, 0.0]), m[head].point([0.0, 11.0, 0.0]));
        assert!(near(a, m[body].point([0.0, 10.0, 0.0])) && near(b, [a[0], a[1] + 1.0, a[2]]));
        // Scaled to nothing by a parent: still nothing.
        pose.bones.get_mut("body").unwrap().scale = [0.0; 3];
        let m = g.bone_matrices(&pose);
        assert!(near(m[head].point([0.0, 11.0, 0.0]), m[head].point([0.0, 10.0, 0.0])));
    }

    #[test]
    fn inverse_affine() {
        let m = Mat4::translate([3.0, -2.0, 7.0]).mul(&Mat4::euler_zyx([20.0, -35.0, 50.0])).mul(&Mat4::scale([2.0, 0.5, 1.5]));
        let p = m.inverse_affine().mul(&m).point([1.0, 2.0, 3.0]);
        assert!((p[0] - 1.0).abs() < 1e-4 && (p[1] - 2.0).abs() < 1e-4 && (p[2] - 3.0).abs() < 1e-4);
    }

    #[test]
    fn rotation_order() {
        let p = Mat4::euler_zyx([90.0, 0.0, 90.0]).point([0.0, 1.0, 0.0]);
        // x first: (0,1,0) -> (0,0,1); then z leaves it.
        assert!((p[0]).abs() < 1e-5 && (p[1]).abs() < 1e-5 && (p[2] - 1.0).abs() < 1e-5);
    }
}
