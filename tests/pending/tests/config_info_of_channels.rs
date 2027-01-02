use support::check;

#[test]
fn config_info_names_the_choices_for_channels() {
    check(&[(
        "CONFIG INFO acl-pubsub-default",
        b"*1\r\n*8\r\n$4\r\nname\r\n$18\r\nacl-pubsub-default\r\n$4\r\ntype\r\n$4\r\nenum\r\n$5\r\nflags\r\n*0\r\n$6\r\nvalues\r\n*2\r\n$11\r\nallchannels\r\n$13\r\nresetchannels\r\n",
    )]);
}
