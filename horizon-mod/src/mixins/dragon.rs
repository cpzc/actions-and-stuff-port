fn dragon(
    game: &Game<'_>,
    d: &Dragon,
    camera: glam::DVec3,
    alpha: f64,
    out: &mut Vec<Vertex>,
    additive: &mut Vec<Vertex>,
) -> ::core::ops::ControlFlow<()> {
    // The game asks no mod about its dragon, so the hook every other mob has is asked here.
    if d.id == 0 {
        return ::core::ops::ControlFlow::Continue(());
    }
    let a = alpha as f32;
    let p = d.previous.lerp(d.position, alpha);
    let pos = glam::DVec3::new(p.x, p.y, p.z);
    let block = [pos.x, pos.y, pos.z].map(|c| c.floor() as i32);
    let l = game.world.light(block[0], block[1], block[2]);
    let light = (u32::from(l >> 4) * 16) | ((u32::from(l & 15) * 16) << 8);
    let yaw = d.sample_lerp(0, a).1;
    let render = mod_api::game::MobRender {
        id: d.id,
        kind: "minecraft:ender_dragon",
        custom_name: None,
        baby: false,
        partial: a,
        age: game.visual_ticks() as f32 + a,
        body_yaw: yaw,
        head_yaw: 0.0,
        pitch: 0.0,
        walk_position: 0.0,
        walk_speed: 0.0,
        hurt_time: d.hurt_time,
        death_time: d.death_time,
        on_ground: false,
    };
    let first = out.len();
    let mut draw = crate::game::native_block_entity_draw::BlockEntityDraw::posed(
        a,
        game.world.game_time,
        light,
        block,
        crate::game::native_mob_draw::mob_pose(pos - camera, yaw),
        horizon_client::block_entity_render::diffuse_lights(game.nether_lighting()),
        ::std::mem::take(out),
    )
    .animated(game.animation_time());
    let mut hidden = ::core::default::Default::default();
    let mut canceled = false;
    game.native_render_living_pre(&render, &mut draw, &mut hidden, &mut canceled);
    *out = draw.into_vertices();
    if !canceled {
        out.truncate(first);
        return ::core::ops::ControlFlow::Continue(());
    }
    // What the game's own dragon has besides its model: the dissolve and rays of its death, and
    // the beam from the crystal that heals it.
    if d.death_time > 0 {
        let death = d.death_time as f32 + a;
        let sprites = &game.gui.atlas.sprites;
        let own = mod_actions_and_stuff::patches::dissolve()
            .and_then(|(mask, skins)| Some((*sprites.get(&mask)?, skins.iter().filter_map(|s| sprites.get(s).copied()).collect::<Vec<_>>())));
        if let Some((mask, skins)) = own {
            // Bedrock's: gone where half the opacity is more than the mask's times this. The mask
            // is the other way round here, as this game takes its high places first.
            let left = 1.0 - 0.5 / ((1.0 - death / 200.0) * 2.0 + 0.3).max(0.01);
            let fade = ((left.clamp(0.0, 1.0) * 255.0) as u32) << 24;
            for quad in out[first..].chunks_exact_mut(4) {
                let mid = [0, 1].map(|i| quad.iter().map(|v| v.uv[i]).sum::<f32>() / 4.0);
                let Some(skin) = skins.iter().find(|s| (s.u0..=s.u1).contains(&mid[0]) && (s.v0..=s.v1).contains(&mid[1])) else { continue };
                for v in quad {
                    v.glint_uv = [
                        mask.u0 + (mask.u1 - mask.u0) * (v.uv[0] - skin.u0) / (skin.u1 - skin.u0),
                        mask.v0 + (mask.v1 - mask.v0) * (v.uv[1] - skin.v0) / (skin.v1 - skin.v0),
                    ];
                    v.color = (v.color & 0x00FF_FFFF) | fade;
                    v.layer = (v.layer & !0xFFFF) | horizon_client::gfx::DISSOLVE_OVERLAY;
                }
            }
        }
        let h = |delay: usize| d.sample_lerp(delay, a);
        let rise = (h(5).0 - h(10).0) as f32;
        let base = glam::Mat4::from_translation((pos - camera).as_vec3())
            * glam::Mat4::from_rotation_y((-h(7).1).to_radians())
            * glam::Mat4::from_rotation_x((rise * 10.0).to_radians())
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.0, 1.0))
            * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, -2.501, -2.0));
        let rays = additive.len();
        game.dragon_rays(base, death / 200.0, additive);
        for v in &mut additive[rays..] {
            v.layer |= u32::from(horizon_client::mesher::VERY_BRIGHT) << 16;
            // Bedrock's are fainter, going by pictures of both.
            v.color = (v.color & 0x00FF_FFFF) | ((v.color >> 24) * 2 / 5) << 24;
        }
    }
    game.lit_entity(first..out.len());
    if let Some(c) = d
        .nearest_crystal
        .and_then(|c| game.crystals.get(game.crystals.locate(c)?))
    {
        let bob = f64::from(horizon_client::end_crystal::y(c.time as f32 + a));
        let to = glam::DVec3::new(c.position.x, c.position.y + bob, c.position.z);
        game.crystal_beam(pos, to - pos, game.visual_ticks() as f32 + a, camera, out);
    }
    ::core::ops::ControlFlow::Break(())
}
