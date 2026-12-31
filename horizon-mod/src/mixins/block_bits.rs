fn block_bits(engine: &mut ParticleEngine, options: &ParticleOptions) {
    if options.mod_particle.is_none()
        && options.block.is_some()
        && let Some(PendingParticle::Ordinary(bit)) = engine.pending.last_mut()
        && bit.ty == options.ty
    {
        mod_actions_and_stuff::patches::block_bit(&mut bit.rgba);
    }
}
