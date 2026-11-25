#[tokio::main]
async fn main() -> anyhow::Result<()> {
    ruca_push_gateway::run().await
}
