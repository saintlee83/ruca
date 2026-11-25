#[tokio::main]
async fn main() -> anyhow::Result<()> {
    ruca_relay_edge::fence::run().await
}
