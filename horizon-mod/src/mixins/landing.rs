fn landing(game: &mut Game<'_>, speed: f64) -> ::core::ops::ControlFlow<()> {
    // Guests of a world opened to others are still sent it. Without speed it's a sniffer digging.
    if speed > 0.0 && game.lan.is_none() && mod_actions_and_stuff::patches::lands_clean() {
        ::core::ops::ControlFlow::Break(())
    } else {
        ::core::ops::ControlFlow::Continue(())
    }
}
