fn stands(game: &mut Game<'_>) {
    mod_actions_and_stuff::patches::stands(
        game.armor_stands
            .iter()
            .map(|a| (a.id, a.pose, [a.invisible, a.small, a.no_base_plate])),
    );
    let at = |v: horizon_core::geometry::Vec3| [v.x, v.y, v.z];
    mod_actions_and_stuff::patches::flights(
        game.hook
            .as_slice()
            .iter()
            .map(|h| (h.id, at(h.previous), at(h.position)))
            .chain(game.remote_hooks.iter().map(|h| (h.id, at(h.previous), at(h.position))))
            .chain(game.tridents.iter().map(|t| (t.id, at(t.previous), at(t.position))))
            .chain(game.rockets.iter().map(|r| (r.id, at(r.previous), at(r.position))))
            .chain(game.potions.thrown.iter().map(|t| (t.id, at(t.previous), at(t.position))))
            .chain(game.orbs.iter().map(|o| (o.id, at(o.previous), at(o.position))))
            .chain(game.end.eye_motions().map(|(id, was, now)| (id, was.to_array(), now.to_array()))),
    );
}
