//! WASI Preview 1 and Preview 2 commands with isolated streams, memory and deadlines.
use anyhow::Result;
use protocol::{ExecutionLimits, Outcome, WasiVersion};
use std::{sync::mpsc, thread, time::Duration};
use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap};
use wasmtime_wasi::p2::{
    bindings::sync::Command,
    pipe::{MemoryInputPipe, MemoryOutputPipe},
};
use wasmtime_wasi::{I32Exit, WasiCtx, WasiCtxView, WasiView};

struct State {
    ctx: WasiCtx,
    p1: Option<wasmtime_wasi::p1::WasiP1Ctx>,
    table: ResourceTable,
    limits: StoreLimits,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.ctx,
            table: &mut self.table,
        }
    }
}

pub struct CommandOutput {
    pub computation_seconds: Option<f64>,
    pub setup_seconds: f64,
    pub exit_code: u32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub failure: Option<Outcome>,
}

#[cfg(test)]
fn run(
    bytes: &[u8],
    args: &[String],
    input: Vec<u8>,
    limits: &ExecutionLimits,
) -> Result<CommandOutput> {
    run_version(bytes, args, input, limits, WasiVersion::Preview2)
}

pub fn run_version(
    bytes: &[u8],
    args: &[String],
    input: Vec<u8>,
    limits: &ExecutionLimits,
    version: WasiVersion,
) -> Result<CommandOutput> {
    let setup_started = std::time::Instant::now();
    anyhow::ensure!(limits.valid(), "invalid command limits");
    let mut config = Config::new();
    config.wasm_component_model(true).epoch_interruption(true);
    let engine = Engine::new(&config)?;
    enum Guest {
        Preview1(wasmtime::Module),
        Preview2(Component),
    }
    // Compilation is outside the guest execution deadline and timing metric.
    let guest = match version {
        WasiVersion::Preview1 => {
            Guest::Preview1(wasmtime::Module::new(&engine, bytes)?)
        }
        WasiVersion::Preview2 => {
            Guest::Preview2(Component::new(&engine, bytes)?)
        }
    };
    // One sentinel byte lets us detect output overflow without unbounded I/O.
    let stdout = MemoryOutputPipe::new(limits.stdout_bytes as usize + 1);
    let stderr = MemoryOutputPipe::new(limits.stderr_bytes as usize + 1);
    let mut builder = WasiCtx::builder();
    builder
        .arg("job")
        .args(args)
        .stdin(MemoryInputPipe::new(input))
        .stdout(stdout.clone())
        .stderr(stderr.clone())
        .allow_tcp(false)
        .allow_udp(false)
        .allow_ip_name_lookup(false);
    let p1 = (version == WasiVersion::Preview1).then(|| builder.build_p1());
    let ctx = if p1.is_none() {
        builder.build()
    } else {
        WasiCtx::builder().build()
    };
    let mut store = Store::new(
        &engine,
        State {
            ctx,
            p1,
            table: ResourceTable::new(),
            limits: StoreLimitsBuilder::new()
                .memory_size(limits.memory_bytes as usize)
                .memories(1)
                .tables(8)
                .table_elements(65_536)
                .instances(32)
                .trap_on_grow_failure(true)
                .build(),
        },
    );
    store.limiter(|state| &mut state.limits);
    store.set_epoch_deadline(1);
    let mut computation_seconds = None;
    let mut setup_seconds = 0.0;
    let result = thread::scope(|scope| {
        let (done, timer) = mpsc::channel::<()>();
        let engine = &engine;
        scope.spawn(move || {
            if matches!(
                timer.recv_timeout(Duration::from_millis(limits.timeout_ms,)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                engine.increment_epoch();
            }
        });
        let result = (|| match &guest {
            Guest::Preview1(module) => {
                let mut linker = wasmtime::Linker::new(engine);
                wasmtime_wasi::p1::add_to_linker_sync(
                    &mut linker,
                    |state: &mut State| state.p1.as_mut().unwrap(),
                )?;
                let instance = linker.instantiate(&mut store, module)?;
                let entry =
                    instance.get_typed_func::<(), ()>(&mut store, "_start")?;
                let started = std::time::Instant::now();
                setup_seconds =
                    started.duration_since(setup_started).as_secs_f64();
                let result = entry.call(&mut store, ());
                computation_seconds = Some(started.elapsed().as_secs_f64());
                result?;
                Ok(0)
            }
            Guest::Preview2(component) => {
                let mut linker = Linker::new(engine);
                wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
                let command =
                    Command::instantiate(&mut store, component, &linker)?;
                let entry = command.wasi_cli_run();
                let started = std::time::Instant::now();
                setup_seconds =
                    started.duration_since(setup_started).as_secs_f64();
                let result = entry.call_run(&mut store);
                computation_seconds = Some(started.elapsed().as_secs_f64());
                Ok::<_, anyhow::Error>(if result?.is_ok() { 0 } else { 1 })
            }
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
                failure = Some(
                    if matches!(
                        error.downcast_ref::<Trap>(),
                        Some(Trap::Interrupt)
                    ) {
                        Outcome::TimedOut
                    } else if message.contains("memory")
                        && (message.contains("limit")
                            || message.contains("grow"))
                    {
                        Outcome::ResourceLimit { message }
                    } else {
                        Outcome::Trapped { message }
                    },
                );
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
        exit_code,
        stdout: stdout.to_vec(),
        stderr: stderr.to_vec(),
        failure,
        computation_seconds,
        setup_seconds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn component(body: &str) -> Vec<u8> {
        wat::parse_str(format!(
            r#"(component
            (core module $m
                (func (export "run") (result i32) {body}))
            (core instance $i (instantiate $m))
            (func $run (result (result))
                (canon lift (core func $i "run")))
            (instance (export "wasi:cli/run@0.2.0")
                (export "run" (func $run))))"#
        ))
        .unwrap()
    }

    #[test]
    fn command_exit_is_distinct_from_a_trap() {
        let limits = ExecutionLimits::default();
        let success =
            run(&component("i32.const 0"), &[], vec![], &limits).unwrap();
        assert_eq!(success.exit_code, 0);
        assert!(success.computation_seconds.unwrap() >= 0.0);
        assert!(success.failure.is_none());
        let failure =
            run(&component("i32.const 1"), &[], vec![], &limits).unwrap();
        assert_eq!(failure.exit_code, 1);
        assert!(failure.failure.is_none());
        let trap =
            run(&component("unreachable"), &[], vec![], &limits).unwrap();
        assert!(matches!(trap.failure, Some(Outcome::Trapped { .. })));
        assert!(trap.computation_seconds.is_some());
    }

    #[test]
    fn preview1_preserves_arguments_streams_exit_code_and_timing() {
        let module = wat::parse_str(
            r#"(module
            (import "wasi_snapshot_preview1" "args_sizes_get"
                (func $sizes (param i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "args_get"
                (func $args (param i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "fd_read"
                (func $read (param i32 i32 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "fd_write"
                (func $write (param i32 i32 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "proc_exit"
                (func $exit (param i32)))
            (memory (export "memory") 1)
            (func (export "_start")
                i32.const 32 i32.const 36 call $sizes drop
                i32.const 32 i32.load i32.const 2 i32.ne
                if unreachable end
                i32.const 64 i32.const 128 call $args drop
                i32.const 68 i32.load i32.load8_u i32.const 100 i32.ne
                if unreachable end
                i32.const 0 i32.const 256 i32.store
                i32.const 4 i32.const 16 i32.store
                i32.const 0 i32.const 0 i32.const 1 i32.const 16
                call $read drop
                i32.const 4 i32.const 16 i32.load i32.store
                i32.const 1 i32.const 0 i32.const 1 i32.const 20
                call $write drop
                i32.const 2 i32.const 0 i32.const 1 i32.const 20
                call $write drop
                i32.const 7 call $exit))"#,
        )
        .unwrap();
        let output = run_version(
            &module,
            &["demo".into()],
            b"input".to_vec(),
            &ExecutionLimits::default(),
            WasiVersion::Preview1,
        )
        .unwrap();
        assert_eq!(output.stdout, b"input");
        assert_eq!(output.stderr, b"input");
        assert_eq!(output.exit_code, 7);
        assert!(output.failure.is_none());
        assert!(output.computation_seconds.unwrap() >= 0.0);
    }

    #[test]
    fn preview1_interrupts_loops_and_distinguishes_traps() {
        for (body, timeout) in [
            ("unreachable", false),
            ("(loop $forever br $forever)", true),
        ] {
            let module = wat::parse_str(format!(
                "(module (memory (export \"memory\") 1) \
                    (func (export \"_start\") {body}))",
            ))
            .unwrap();
            let output = run_version(
                &module,
                &[],
                vec![],
                &ExecutionLimits {
                    timeout_ms: if timeout { 20 } else { 30_000 },
                    ..ExecutionLimits::default()
                },
                WasiVersion::Preview1,
            )
            .unwrap();
            if timeout {
                assert!(matches!(output.failure, Some(Outcome::TimedOut)));
            } else {
                assert!(matches!(
                    output.failure,
                    Some(Outcome::Trapped { .. })
                ));
            }
            assert!(output.computation_seconds.is_some());
        }
    }

    #[test]
    fn interrupts_nonterminating_commands() {
        let limits = ExecutionLimits {
            timeout_ms: 20,
            ..ExecutionLimits::default()
        };
        let output = run(
            &component("(loop $forever br $forever) i32.const 0"),
            &[],
            vec![],
            &limits,
        )
        .unwrap();
        assert!(matches!(output.failure, Some(Outcome::TimedOut)));
    }
}
