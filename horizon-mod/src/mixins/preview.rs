fn preview(
    game: &Game<'_>,
    batch: &mut HudBatch,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    size: f32,
    offset_y: f32,
) -> ::core::ops::ControlFlow<()> {
    // The game asks no mod about the player on its inventory screens, so the hook it has in the
    // world is asked here, with the pose the game gives its own (`draw_player_preview`).
    let on = ::core::ops::ControlFlow::Continue(());
    let Some(m) = game.player_model.as_ref() else { return on };
    if game.player.as_ref().is_some_and(|p| p.health.dead_or_dying()) {
        return on;
    }
    let cursor = game.cursor.pixel();
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let x_angle = ((cx - cursor.0) / 40.0).atan();
    let y_angle = ((cy - cursor.1) / 40.0).atan();
    let mut m = m.clone();
    m.extra.model_scale = 0.0;
    m.extra.mount = None;
    m.extra.vehicle_body = None;
    m.body_yaw = 180.0 + x_angle * 20.0;
    m.previous_body_yaw = m.body_yaw;
    m.head_yaw = m.body_yaw + x_angle * 20.0;
    m.previous_head_yaw = m.head_yaw;
    m.head_pitch = -y_angle * 20.0;
    m.previous_head_pitch = m.head_pitch;
    m.extra.shown_head_pitch = [None; 2];
    m.previous = m.position;
    let id = crate::game::native_mob_draw::render_id(m.id, true, game.own_entity_id());
    let render = crate::game::native_mob_draw::mob_render(&m, id, 1.0);
    let mut draw = crate::game::native_block_entity_draw::BlockEntityDraw::posed(
        1.0,
        game.world.game_time,
        240 | 240 << 8,
        [m.position.x, m.position.y, m.position.z].map(|c| c.floor() as i32),
        crate::game::native_mob_draw::mob_pose(glam::DVec3::ZERO, render.body_yaw),
        horizon_client::block_entity_render::diffuse_lights(false),
        ::std::vec::Vec::new(),
    )
    .animated(game.animation_time())
    // The screen lights each face itself.
    .lit_after(true);
    let name = game.own_profile_name();
    let who = PlayerRender { name: &name, local: true };
    let mut hidden = ::core::default::Default::default();
    let mut canceled = false;
    game.native_render_player_pre(&render, &who, &mut draw, &mut hidden, &mut canceled);
    if !canceled {
        return on;
    }
    let verts = draw.into_vertices();
    let height = if m.extra.crouching { 1.5 } else { 1.8 };
    let gui = glam::Mat4::from_translation(glam::Vec3::new(cx, cy, 0.0))
        * glam::Mat4::from_scale(glam::Vec3::new(size, size, -size))
        * glam::Mat4::from_translation(glam::Vec3::new(0.0, height / 2.0 + offset_y, 0.0))
        * glam::Mat4::from_rotation_z(::std::f32::consts::PI)
        * glam::Mat4::from_rotation_x((y_angle * 20.0).to_radians());
    let fire = game
        .player
        .as_ref()
        .filter(|p| p.fire_ticks > 0 && !p.spectator && !game.own_flames_hidden())
        .map(|p| (p.dimensions.width, p.dimensions.height));
    // Bedrock's faces show from both sides, as they do in the world.
    let both = [0..verts.len()];
    let glints = preview_glint_quads(&verts, gui, &both, game.glint_frame);
    let quads = player_preview_quads_no_cull(verts, gui, fire, &game.gui.atlas.sprites, &both);
    emit_preview(batch, quads, glints, [x0, y0, x1, y1]);
    ::core::ops::ControlFlow::Break(())
}
