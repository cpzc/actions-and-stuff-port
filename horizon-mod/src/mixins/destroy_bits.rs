fn destroy_bits(game: &mut Game<'_>, pos: [i32; 3], state: BlockStateId) -> ::core::ops::ControlFlow<()> {
    // The game's own steps, as its push is inside a closure, where no patch reaches.
    if game.settings.extras.hide_block_particles
        || !game.res.facts().get(state).spawn_terrain_particles
    {
        return ::core::ops::ControlFlow::Break(());
    }
    let Some((sprite, tint)) = game.debris_material(state, pos, None) else {
        return ::core::ops::ControlFlow::Break(());
    };
    if mod_actions_and_stuff::patches::broke(&game.res.facts().get(state).name, pos, tint, game.particles.camera, game.particles.particle_level) {
        return ::core::ops::ControlFlow::Break(());
    }
    let boxes = game.particle_shape(pos, state);
    horizon_client::particles::destroy_positions(pos, &boxes, |p, v| {
        let mut bit = Particle::terrain(game.particles.random(), p, v, sprite.clone(), tint);
        mod_actions_and_stuff::patches::block_bit(&mut bit.rgba);
        game.particles.push(bit);
    });
    ::core::ops::ControlFlow::Break(())
}
