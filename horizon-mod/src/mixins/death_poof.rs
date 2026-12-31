fn death_poof() -> ::core::ops::ControlFlow<()> {
    if mod_actions_and_stuff::patches::dies_clean() {
        ::core::ops::ControlFlow::Break(())
    } else {
        ::core::ops::ControlFlow::Continue(())
    }
}
