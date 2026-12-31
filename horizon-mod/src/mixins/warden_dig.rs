fn warden_dig() -> ::core::ops::ControlFlow<()> {
    if mod_actions_and_stuff::patches::lands_clean() {
        ::core::ops::ControlFlow::Break(())
    } else {
        ::core::ops::ControlFlow::Continue(())
    }
}
