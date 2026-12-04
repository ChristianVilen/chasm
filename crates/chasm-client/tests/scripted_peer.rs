//! Runs the `scripted_peer` example as a test.

#[allow(dead_code)]
#[path = "../examples/scripted_peer.rs"]
mod example;

#[test]
fn client_follows_the_script() {
    example::run(false).unwrap();
}
