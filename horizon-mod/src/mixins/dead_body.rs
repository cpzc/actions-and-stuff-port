fn dead_body(game: &Game<'_>, shown: bool) -> bool {
    shown
        || (game.own_body_in_view()
            && game.death_time().is_some_and(|t| t < 20)
            && mod_actions_and_stuff::patches::shows_dead())
}
