use super::package::{self, Sources};
use rquickjs::{CatchResultExt, Context, Ctx, FromJs, Function, Module, Promise, Runtime};
use serde_json::Value;
use std::{
    io,
    time::{Duration, Instant},
};

fn settle<'js, T: FromJs<'js>>(
    ctx: &Ctx<'js>,
    promise: Promise<'js>,
    deadline: Instant,
) -> rquickjs::Result<T> {
    while Instant::now() < deadline {
        if let Some(result) = promise.result() {
            return result;
        }
        if !ctx.execute_pending_job() {
            break;
        }
    }
    Err(rquickjs::Error::WouldBlock)
}

fn runtime(sources: &Sources) -> io::Result<(Runtime, Instant)> {
    let runtime = Runtime::new().map_err(io::Error::other)?;
    runtime.set_memory_limit(48 * 1024 * 1024);
    runtime.set_max_stack_size(512 * 1024);
    let deadline = Instant::now() + Duration::from_secs(2);
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    package::configure(&runtime, sources);
    Ok((runtime, deadline))
}

pub fn validate(main: &str, sources: &Sources) -> io::Result<()> {
    let (runtime, _) = runtime(sources)?;
    let context = Context::full(&runtime).map_err(io::Error::other)?;
    context.with(|ctx| {
        // Compile and resolve static imports without running the installer-supplied program.
        Module::declare(ctx.clone(), main, sources[main].as_str())
            .map(drop)
            .catch(&ctx)
            .map_err(|e| io::Error::other(format!("Invalid worker module: {e}")))
    })
}

pub fn run(main: &str, sources: &Sources, input: &Value) -> io::Result<Value> {
    let (runtime, deadline) = runtime(sources)?;
    let context = Context::full(&runtime).map_err(io::Error::other)?;
    let text = context.with(|ctx| {
        let evaluate = || -> rquickjs::Result<String> {
            let sdk: Function = ctx.eval(include_str!("sdk.js"))?;
            let data = ctx.json_parse(input.to_string())?;
            let (module, initialized) =
                Module::declare(ctx.clone(), main, sources[main].as_str())?.eval()?;
            settle::<()>(&ctx, initialized, deadline)?;
            let activate: Function = module.get("default")?;
            let result: Promise = sdk.call((activate, data))?;
            settle(&ctx, result, deadline)
        };
        evaluate()
            .catch(&ctx)
            .map_err(|e| io::Error::other(format!("Worker failed: {e}")))
    })?;
    if text.len() > 6 * 1024 * 1024 {
        return Err(io::Error::other("Worker result and state exceed 6 MiB"));
    }
    Ok(serde_json::from_str(&text)?)
}
