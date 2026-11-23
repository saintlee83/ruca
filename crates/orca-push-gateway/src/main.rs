#[tokio::main]
async fn main() -> anyhow::Result<()> {
    orca_push_gateway::run().await
}
