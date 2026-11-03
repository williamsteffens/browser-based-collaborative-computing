//! WASI Preview 2 commands with isolated streams, memory and deadlines.
use anyhow::Result;
use protocol::{ExecutionLimits, Outcome};
use std::{sync::mpsc, thread, time::Duration};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap};
use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView, I32Exit};
use wasmtime_wasi::p2::{bindings::sync::Command, pipe::{
    MemoryInputPipe, MemoryOutputPipe,
}};

struct State {
    ctx: WasiCtx,
    table: ResourceTable,
    limits: StoreLimits,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.ctx, table: &mut self.table }
    }
}

pub struct CommandOutput {
    pub computation_seconds: Option<f64>,
    pub exit_code: u32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub failure: Option<Outcome>,
}

pub fn run(
    bytes: &[u8], args: &[String], input: Vec<u8>, limits: &ExecutionLimits,
) -> Result<CommandOutput> {
    anyhow::ensure!(limits.valid(), "invalid command limits");
    let mut config = Config::new();
    config.wasm_component_model(true).epoch_interruption(true);
    let engine = Engine::new(&config)?;
    let component = Component::new(&engine, bytes)?;
    let mut linker = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
    // One sentinel byte lets us detect output overflow without unbounded I/O.
    let stdout = MemoryOutputPipe::new(limits.stdout_bytes as usize + 1);
    let stderr = MemoryOutputPipe::new(limits.stderr_bytes as usize + 1);
    let ctx = WasiCtx::builder()
        .arg("job").args(args)
        .stdin(MemoryInputPipe::new(input))
        .stdout(stdout.clone()).stderr(stderr.clone())
        .allow_tcp(false).allow_udp(false).allow_ip_name_lookup(false)
        .build();
    let mut store = Store::new(&engine, State {
        ctx, table: ResourceTable::new(),
        limits: StoreLimitsBuilder::new()
            .memory_size(limits.memory_bytes as usize)
            .memories(1).tables(8).table_elements(65_536)
            .instances(32).trap_on_grow_failure(true).build(),
    });
    store.limiter(|state| &mut state.limits);
    store.set_epoch_deadline(1);
    let mut computation_seconds = None;
    let result = thread::scope(|scope| {
        let (done, timer) = mpsc::channel::<()>();
        let engine = &engine;
        scope.spawn(move || {
            if matches!(timer.recv_timeout(Duration::from_millis(
                limits.timeout_ms,
            )), Err(mpsc::RecvTimeoutError::Timeout)) {
                engine.increment_epoch();
            }
        });
        let result = (|| {
            let command = Command::instantiate(&mut store, &component, &linker)?;
            let entry = command.wasi_cli_run();
            let started = std::time::Instant::now();
            let result = entry.call_run(&mut store);
            computation_seconds = Some(started.elapsed().as_secs_f64());
            let result = result?;
            Ok::<_, anyhow::Error>(if result.is_ok() { 0 } else { 1 })
        })();
        drop(done);
        result
    });
    let stdout = stdout.contents();
    let stderr = stderr.contents();
    let mut failure = None;
    let exit_code = match result {
        Ok(code) => code,
        Err(error) => {
            if let Some(I32Exit(code)) = error.downcast_ref::<I32Exit>() {
                *code as u32
            } else {
                let message = format!("{error:#}");
                failure = Some(if matches!(
                    error.downcast_ref::<Trap>(), Some(Trap::Interrupt)
                ) {
                    Outcome::TimedOut
                } else if message.contains("memory")
                    && (message.contains("limit") || message.contains("grow"))
                {
                    Outcome::ResourceLimit { message }
                } else {
                    Outcome::Trapped { message }
                });
                1
            }
        }
    };
    if stdout.len() as u64 > limits.stdout_bytes
        || stderr.len() as u64 > limits.stderr_bytes
    {
        failure = Some(Outcome::ResourceLimit {
            message: "command output exceeded byte limit".into(),
        });
    }
    Ok(CommandOutput {
        exit_code, stdout: stdout.to_vec(), stderr: stderr.to_vec(), failure,
        computation_seconds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn component(body: &str) -> Vec<u8> {
        wat::parse_str(format!(r#"(component
            (core module $m
                (func (export "run") (result i32) {body}))
            (core instance $i (instantiate $m))
            (func $run (result (result))
                (canon lift (core func $i "run")))
            (instance (export "wasi:cli/run@0.2.0")
                (export "run" (func $run))))"#)).unwrap()
    }

    #[test]
    fn command_exit_is_distinct_from_a_trap() {
        let limits = ExecutionLimits::default();
        let success = run(&component("i32.const 0"), &[], vec![], &limits)
            .unwrap();
        assert_eq!(success.exit_code, 0);
        assert!(success.computation_seconds.unwrap() >= 0.0);
        assert!(success.failure.is_none());
        let failure = run(&component("i32.const 1"), &[], vec![], &limits)
            .unwrap();
        assert_eq!(failure.exit_code, 1);
        assert!(failure.failure.is_none());
        let trap = run(&component("unreachable"), &[], vec![], &limits)
            .unwrap();
        assert!(matches!(trap.failure, Some(Outcome::Trapped { .. })));
        assert!(trap.computation_seconds.is_some());
    }

    #[test]
    fn interrupts_nonterminating_commands() {
        let limits = ExecutionLimits {
            timeout_ms: 20, ..ExecutionLimits::default()
        };
        let output = run(
            &component("(loop $forever br $forever) i32.const 0"),
            &[], vec![], &limits,
        ).unwrap();
        assert!(matches!(output.failure, Some(Outcome::TimedOut)));
    }
}
