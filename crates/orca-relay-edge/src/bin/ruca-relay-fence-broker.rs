#[tokio::main]
async fn main() -> anyhow::Result<()> {
    orca_relay_edge::fence::run().await
}
