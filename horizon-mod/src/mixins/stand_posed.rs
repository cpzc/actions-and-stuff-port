fn stand_posed(base: glam::Mat4) {
    // The model hangs 1.501 blocks over the feet, upside down (`LivingEntityRenderer`).
    mod_actions_and_stuff::patches::stand_at(base.transform_point3(glam::Vec3::new(0.0, 1.501, 0.0)).to_array());
}
