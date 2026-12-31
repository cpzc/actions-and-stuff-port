//! A Bedrock animation runtime for porting resource-pack animations (Actions &
//! Stuff) to Horizon: Molang, animations, controllers and client-entity scripts,
//! sampled frame by frame into bone poses. No Horizon types here, so it builds
//! and tests on its own; the native mod feeds it the game's state.

pub mod anim;
pub mod json;
pub mod controller;
pub mod geo;
pub mod molang;
pub mod pack;
pub mod particle;
pub mod pose;
pub mod render;
pub mod runner;

pub use molang::{Host, Value};
pub use geo::{Geometry, Mat4};
pub use pack::{EntityDef, Pack};
pub use pose::{BoneTransform, Pose};
pub use runner::Runner;
