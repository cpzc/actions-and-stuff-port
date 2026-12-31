fn stand_items(
    game: &Game<'_>,
    a: &ArmorStand,
    anchor: &dyn Fn(&str) -> Option<glam::Mat4>,
    light: u32,
    far: bool,
    skin: &mut Option<&mut horizon_client::mobs::skin::Skin>,
    out: &mut Vec<Vertex>,
) -> ::core::ops::ControlFlow<()> {
    // The game asks no mod about its stands, so the hook the mobs have is asked for their hands.
    let Some((at, yaw)) = mod_actions_and_stuff::patches::stand_holds(a.id).filter(|_| !far) else {
        return ::core::ops::ControlFlow::Continue(());
    };
    let render = mod_api::game::MobRender {
        id: a.id,
        kind: "minecraft:armor_stand",
        custom_name: None,
        baby: false,
        partial: 0.0,
        age: 0.0,
        body_yaw: yaw,
        head_yaw: 0.0,
        pitch: 0.0,
        walk_position: 0.0,
        walk_speed: 0.0,
        hurt_time: 0,
        death_time: 0,
        on_ground: true,
    };
    let mut draw = crate::game::native_block_entity_draw::BlockEntityDraw::posed(
        0.0,
        game.world.game_time,
        light,
        [a.position.x, a.position.y, a.position.z].map(|c| c.floor() as i32),
        crate::game::native_mob_draw::mob_pose(glam::Vec3::from_array(at).as_dvec3(), yaw),
        horizon_client::block_entity_render::diffuse_lights(game.nether_lighting()),
        ::std::mem::take(out),
    )
    .animated(game.animation_time());
    let mut hidden = ::core::default::Default::default();
    let mut canceled = false;
    game.native_render_living_pre(&render, &mut draw, &mut hidden, &mut canceled);
    *out = draw.into_vertices();
    let drawn = mod_actions_and_stuff::patches::stand_hands();
    if drawn == [false; 2] {
        return ::core::ops::ControlFlow::Continue(());
    }
    // The game still draws the other hand, and a head worn.
    let mut rest = a.clone();
    for (i, _) in drawn.iter().enumerate().filter(|(_, d)| **d) {
        rest.equipment[i] = None;
    }
    if [0, 1, 5].iter().any(|&i| rest.equipment[i].is_some()) {
        game.armor_stand_items(&rest, anchor, light, far, skin.as_deref_mut(), out);
    }
    ::core::ops::ControlFlow::Break(())
}
