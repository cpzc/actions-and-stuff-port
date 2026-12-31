fn orb_taken(taken: &Taken) -> ::core::ops::ControlFlow<()> {
    if matches!(taken, Taken::Orb(_)) && mod_actions_and_stuff::patches::takes_clean() {
        ::core::ops::ControlFlow::Break(())
    } else {
        ::core::ops::ControlFlow::Continue(())
    }
}
