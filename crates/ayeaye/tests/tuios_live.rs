//! Run by hand against a real TuiOS with `AYEAYE_TUIOS_LIVE_SESSION` naming a
//! scratch session that holds one agent: `cargo test --test tuios_live -- --ignored`.

#[tokio::test]
#[ignore = "needs a live tuios and a scratch session"]
async fn the_live_daemon_lists_reads_and_types_into_a_scratch_agent() {
    let session = std::env::var("AYEAYE_TUIOS_LIVE_SESSION").expect("a scratch session name");
    let tuios = ayeaye::tuios::Tuios::new();
    let agents = tuios.agents().await.expect("list-agents parses");
    let mine = agents
        .iter()
        .find(|agent| agent.session == session)
        .expect("an agent in the scratch session");
    assert!(ayeaye_core::tuios::is_window_id(&mine.window));
    assert_eq!(
        tuios.agent(&mine.window).await.unwrap().unwrap().window,
        mine.window
    );
    let screen = tuios.capture(mine).await.expect("capture");
    println!("screen: {screen}");
    tuios
        .send_text(mine, "-ayeaye live smoke")
        .await
        .expect("send-text");
    // What an agent shows after typing depends on its dialog; the argv shape
    // (`--` before the text) is proved by hand on a plain shell window.
    println!(
        "version: {}",
        tuios.version().await.unwrap().lines().next().unwrap()
    );
    tuios.close(mine).await.expect("close-window");
}
