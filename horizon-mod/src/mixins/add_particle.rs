fn add_particle(
    engine: &mut ParticleEngine,
    options: &ParticleOptions,
    p: [f64; 3],
    v: [f64; 3],
    override_limiter: bool,
) -> ::core::ops::ControlFlow<()> {
    // Not one of a mod's own, nor while the engine only lists what would be made.
    if options.mod_particle.is_some() || engine.requested.is_some() {
        return ::core::ops::ControlFlow::Continue(());
    }
    let far = override_limiter || options.ty.override_limiter();
    let level = engine.particle_level;
    if mod_actions_and_stuff::patches::particle(options.ty.name(), p, v, options.color, engine.camera, level, far) {
        ::core::ops::ControlFlow::Break(())
    } else {
        ::core::ops::ControlFlow::Continue(())
    }
}
