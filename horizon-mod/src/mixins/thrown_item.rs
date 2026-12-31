fn thrown_item(thing: &horizon_client::projectiles::Projectile) -> ::core::ops::ControlFlow<bool> {
    // The flames of a burning one are drawn after this.
    if !thing.on_fire() && mod_actions_and_stuff::patches::no_sprite(thing.kind.id()) {
        ::core::ops::ControlFlow::Break(true)
    } else {
        ::core::ops::ControlFlow::Continue(())
    }
}
