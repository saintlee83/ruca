#[tokio::main]
async fn main() -> anyhow::Result<()> {
    orca_relay_edge::run().await
}
