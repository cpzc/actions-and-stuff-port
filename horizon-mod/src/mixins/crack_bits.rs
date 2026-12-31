fn crack_bits(mut bit: Particle) -> Particle {
    mod_actions_and_stuff::patches::block_bit(&mut bit.rgba);
    bit
}
