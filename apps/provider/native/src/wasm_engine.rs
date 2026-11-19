//! Executes numeric WASM RPC calls. WASI modules can also read the job's
//! input from stdin and write its output to stdout.

use crate::wasi;
use anyhow::{Context, Result, bail, ensure};
use protocol::RpcCall;
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};
use wasmtime::{
    Config, Engine, Instance, Module, Store, StoreLimitsBuilder, Trap, Val,
    ValType,
};

const MAX_MODULES: usize = 16;
const MAX_MEMORY_BYTES: usize = 256 * 1024 * 1024;
const MAX_TABLE_ELEMENTS: usize = 64 * 1024;

pub struct WasmEngine {
    engine: Engine,
    modules: HashMap<String, Module>,
    insertion_order: VecDeque<String>,
    timeout: Duration,
}

impl WasmEngine {
    pub fn new(timeout: Duration) -> Result<Self> {
        ensure!(!timeout.is_zero(), "WASM timeout must be positive");
        let mut config = Config::new();
        config.epoch_interruption(true);
        Ok(Self {
            engine: Engine::new(&config)?,
            modules: HashMap::new(),
            insertion_order: VecDeque::new(),
            timeout,
        })
    }

    pub fn contains(&self, hash: &str) -> bool {
        self.modules.contains_key(hash)
    }

    pub fn compile_and_cache(
        &mut self,
        hash: &str,
        bytes: &[u8],
    ) -> Result<()> {
        if self.contains(hash) {
            return Ok(());
        }
        let module = Module::from_binary(&self.engine, bytes)
            .map_err(anyhow::Error::from)
            .context("invalid WASM module")?;
        ensure!(
            module.imports().all(|import| {
                import.module() == wasi::MODULE && import.ty().func().is_some()
            }),
            "WASM modules may only import WASI functions"
        );
        // Compile before eviction so an invalid module cannot displace a valid one.
        if self.modules.len() >= MAX_MODULES
            && let Some(oldest) = self.insertion_order.pop_front()
        {
            self.modules.remove(&oldest);
        }
        self.modules.insert(hash.to_owned(), module);
        self.insertion_order.push_back(hash.to_owned());
        Ok(())
    }

    /// Run the call with `stdin` as input and return its result and stdout.
    pub fn call(
        &mut self,
        hash: &str,
        rpc: &RpcCall,
        stdin: Vec<u8>,
    ) -> Result<(Value, Vec<u8>)> {
        let module = self
            .modules
            .get(hash)
            .context("WASM module is not cached")?;
        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY_BYTES)
            .table_elements(MAX_TABLE_ELEMENTS)
            .build();
        let mut store =
            Store::new(&self.engine, wasi::Host::new(limits, stdin));
        store.limiter(|host| &mut host.limits);
        store.set_epoch_deadline(1);

        let timeout = self.timeout;
        let engine = &self.engine;
        let value = thread::scope(|scope| {
            let (finished, watchdog) = mpsc::channel::<()>();
            scope.spawn(move || {
                if let Err(RecvTimeoutError::Timeout) =
                    watchdog.recv_timeout(timeout)
                {
                    engine.increment_epoch();
                }
            });
            // Instantiation can execute a start function, so it also needs the watchdog.
            let result = invoke(&mut store, module, rpc);
            drop(finished);
            result.map_err(|error| {
                if matches!(error.downcast_ref::<Trap>(), Some(Trap::Interrupt))
                {
                    anyhow::anyhow!(
                        "WASM execution exceeded the {timeout:?} time limit"
                    )
                } else {
                    error
                }
            })
        })?;
        Ok((value, store.into_data().stdout))
    }
}

fn invoke(
    store: &mut Store<wasi::Host>,
    module: &Module,
    rpc: &RpcCall,
) -> Result<Value> {
    let imports = wasi::imports(store, module)?;
    let instance = Instance::new(&mut *store, module, &imports)?;
    if let Some(initialize) = instance.get_func(&mut *store, "_initialize") {
        initialize.call(&mut *store, &[], &mut [])?;
    }
    let function =
        instance
            .get_func(&mut *store, &rpc.function)
            .with_context(|| {
                format!("missing function export: {}", rpc.function)
            })?;
    let signature = function.ty(&*store);
    let parameters: Vec<_> = signature.params().collect();
    let results: Vec<_> = signature.results().collect();
    ensure!(
        parameters.len() == rpc.arguments.len(),
        "RPC argument count mismatch: expected {}, got {}",
        parameters.len(),
        rpc.arguments.len()
    );
    ensure!(
        results.len() <= 1,
        "RPC must return a single number or no value"
    );
    for ty in &results {
        ensure!(
            matches!(ty, ValType::I32 | ValType::F32 | ValType::F64),
            "unsupported RPC result type: {ty}"
        );
    }
    let arguments = parameters
        .iter()
        .zip(&rpc.arguments)
        .map(|(ty, number)| {
            let value = number
                .as_f64()
                .context("RPC argument must be a finite number")?;
            ensure!(value.is_finite(), "RPC argument must be a finite number");
            Ok(match ty {
                // Match JavaScript's ToInt32 conversion, including truncation and wrapping.
                ValType::I32 => Val::I32(
                    value.trunc().rem_euclid(4_294_967_296.0) as u32 as i32,
                ),
                ValType::F32 => Val::F32((value as f32).to_bits()),
                ValType::F64 => Val::F64(value.to_bits()),
                _ => bail!("unsupported RPC parameter type: {ty}"),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let mut output = vec![Val::I32(0); results.len()];
    match function.call(&mut *store, &arguments, &mut output) {
        Err(error)
            if matches!(
                error.downcast_ref::<wasi::Exit>(),
                Some(wasi::Exit(0))
            ) =>
        {
            return Ok(Value::Null);
        }
        result => result?,
    }
    let value = match output.first() {
        None => return Ok(Value::Null),
        Some(Val::I32(value)) => return Ok(Value::from(*value)),
        Some(Val::F32(bits)) => f32::from_bits(*bits) as f64,
        Some(Val::F64(bits)) => f64::from_bits(*bits),
        _ => bail!("unsupported RPC result"),
    };
    ensure!(
        value.is_finite(),
        "RPC must return a finite number or no value"
    );
    Ok(Value::from(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn engine(source: &str) -> WasmEngine {
        let mut engine = WasmEngine::new(Duration::from_millis(100)).unwrap();
        engine
            .compile_and_cache("module", &wat::parse_str(source).unwrap())
            .unwrap();
        engine
    }

    fn rpc(function: &str, arguments: Value) -> RpcCall {
        RpcCall {
            function: function.into(),
            arguments: serde_json::from_value(arguments).unwrap(),
        }
    }

    /// Call "module" without stdin and return only the RPC result.
    fn call_rpc(engine: &mut WasmEngine, call: &RpcCall) -> Result<Value> {
        engine
            .call("module", call, Vec::new())
            .map(|(value, _)| value)
    }

    #[test]
    fn executes_numeric_exports_and_void() {
        let mut engine = engine(
            r#"(module
            (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add)
            (func (export "float") (param f32) (result f32) local.get 0)
            (func (export "double") (param f64) (result f64) local.get 0)
            (func (export "void")))"#,
        );
        assert_eq!(
            call_rpc(&mut engine, &rpc("add", json!([2, 3]))).unwrap(),
            json!(5)
        );
        assert_eq!(
            call_rpc(&mut engine, &rpc("add", json!([4294967295.9, 2])))
                .unwrap(),
            json!(1)
        );
        assert_eq!(
            call_rpc(&mut engine, &rpc("float", json!([1.25]))).unwrap(),
            json!(1.25)
        );
        assert_eq!(
            call_rpc(&mut engine, &rpc("double", json!([2.5]))).unwrap(),
            json!(2.5)
        );
        assert_eq!(
            call_rpc(&mut engine, &rpc("void", json!([]))).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn isolates_mutable_state_between_calls() {
        let mut engine = engine(
            r#"(module (global $counter (mut i32) (i32.const 0))
            (func (export "next") (result i32)
                global.get $counter i32.const 1 i32.add global.set $counter global.get $counter))"#,
        );
        for _ in 0..2 {
            assert_eq!(
                call_rpc(&mut engine, &rpc("next", json!([]))).unwrap(),
                json!(1)
            );
        }
    }

    #[test]
    fn rejects_invalid_calls_and_non_finite_results() {
        let mut engine = engine(
            r#"(module
            (func (export "arg") (param i32))
            (func (export "wide") (param i64))
            (func (export "multi") (result i32 i32) i32.const 0 i32.const 0)
            (func (export "nan") (result f64) f64.const nan)
            (func (export "trap") unreachable))"#,
        );
        for call in [
            rpc("missing", json!([])),
            rpc("arg", json!([])),
            rpc("wide", json!([1])),
            rpc("multi", json!([])),
            rpc("nan", json!([])),
            rpc("trap", json!([])),
        ] {
            assert!(call_rpc(&mut engine, &call).is_err(), "{}", call.function);
        }
        assert!(
            engine
                .call("unknown", &rpc("arg", json!([1])), Vec::new())
                .is_err()
        );
    }

    #[test]
    fn interrupts_infinite_calls_and_start_functions() {
        for source in [
            r#"(module (func (export "run") (loop $l br $l)))"#,
            r#"(module (func $start (loop $l br $l)) (start $start) (func (export "run")))"#,
        ] {
            let mut engine = engine(source);
            let error =
                call_rpc(&mut engine, &rpc("run", json!([]))).unwrap_err();
            assert!(error.to_string().contains("time limit"), "{error:#}");
        }
    }

    #[test]
    fn enforces_memory_limits() {
        let mut engine =
            engine(r#"(module (memory 4097) (func (export "run")))"#);
        assert!(call_rpc(&mut engine, &rpc("run", json!([]))).is_err());
        let mut engine = self::engine(
            r#"(module (memory 1)
            (func (export "grow") (result i32) i32.const 4096 memory.grow))"#,
        );
        assert_eq!(
            call_rpc(&mut engine, &rpc("grow", json!([]))).unwrap(),
            json!(-1)
        );
    }

    #[test]
    fn reads_stdin_and_writes_stdout_through_wasi() {
        let mut engine = engine(
            r#"(module
            (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
            (import "wasi_snapshot_preview1" "random_get" (func $random (param i32 i32) (result i32)))
            (memory (export "memory") 1)
            ;; An iovec at 0 for a 64-byte buffer at 16; byte counts go to 8.
            (data (i32.const 0) "\10\00\00\00\40")
            (func (export "echo") (result i32)
                (drop (call $read (i32.const 0) (i32.const 0) (i32.const 1) (i32.const 8)))
                (i32.store (i32.const 4) (i32.load (i32.const 8)))
                (drop (call $write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8)))
                (i32.load (i32.const 8)))
            (func (export "exit") (param i32) (call $exit (local.get 0)))
            (func (export "random") (result i32) (call $random (i32.const 0) (i32.const 0))))"#,
        );
        assert_eq!(
            engine
                .call("module", &rpc("echo", json!([])), b"hello".to_vec())
                .unwrap(),
            (json!(5), b"hello".to_vec())
        );
        assert_eq!(
            call_rpc(&mut engine, &rpc("exit", json!([0]))).unwrap(),
            Value::Null
        );
        let error =
            call_rpc(&mut engine, &rpc("exit", json!([1]))).unwrap_err();
        assert!(
            format!("{error:#}").contains("exited with code 1"),
            "{error:#}"
        );
        // Unsupported WASI functions return ENOSYS.
        assert_eq!(
            call_rpc(&mut engine, &rpc("random", json!([]))).unwrap(),
            json!(52)
        );
    }

    #[test]
    fn bounds_cache_and_rejects_invalid_modules() {
        let mut engine = WasmEngine::new(Duration::from_secs(1)).unwrap();
        let bytes = wat::parse_str("(module)").unwrap();
        for index in 0..=MAX_MODULES {
            engine
                .compile_and_cache(&index.to_string(), &bytes)
                .unwrap();
        }
        assert!(!engine.contains("0"));
        assert_eq!(engine.modules.len(), MAX_MODULES);
        assert!(engine.compile_and_cache("bad", b"invalid").is_err());
        let imports =
            wat::parse_str(r#"(module (import "env" "f" (func)))"#).unwrap();
        assert!(engine.compile_and_cache("imports", &imports).is_err());
        assert_eq!(engine.modules.len(), MAX_MODULES);
    }
}
