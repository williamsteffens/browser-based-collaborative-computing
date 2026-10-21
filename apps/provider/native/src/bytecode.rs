//! Runs `bytecode` workloads in Wasmtime, implementing the ABI described in
//! `protocol::bytecode`.

use anyhow::{Context, anyhow};
use std::{
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};
use wasmtime::{
    Caller, Config, Engine, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, Trap,
};

const MAX_MEMORY_BYTES: usize = 256 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_TABLE_ELEMENTS: usize = 64 * 1024;

pub struct BytecodeExecutor {
    engine: Engine,
    linker: Linker<Guest>,
    timeout: Duration,
}

struct Guest {
    input: Vec<u8>,
    output: Vec<u8>,
    limits: StoreLimits,
}

impl BytecodeExecutor {
    pub fn new(timeout: Duration) -> anyhow::Result<Self> {
        let mut config = Config::new();
        config.epoch_interruption(true);
        let engine = Engine::new(&config)?;

        let mut linker = Linker::new(&engine);
        linker.func_wrap("bbcc", "input_len", |caller: Caller<'_, Guest>| {
            caller.data().input.len() as u32
        })?;
        linker.func_wrap(
            "bbcc",
            "input_read",
            |mut caller: Caller<'_, Guest>, ptr: u32, len: u32| -> wasmtime::Result<u32> {
                let (memory, guest) = exported_memory(&mut caller)?.data_and_store_mut(&mut caller);
                let count = guest.input.len().min(len as usize);
                guest_range_mut(memory, ptr, count)
                    .ok_or_else(|| {
                        wasmtime::format_err!("input_read destination is out of bounds")
                    })?
                    .copy_from_slice(&guest.input[..count]);
                Ok(count as u32)
            },
        )?;
        linker.func_wrap(
            "bbcc",
            "output_write",
            |mut caller: Caller<'_, Guest>, ptr: u32, len: u32| -> wasmtime::Result<()> {
                let (memory, guest) = exported_memory(&mut caller)?.data_and_store_mut(&mut caller);
                let bytes = guest_range_mut(memory, ptr, len as usize)
                    .ok_or_else(|| wasmtime::format_err!("output_write source is out of bounds"))?;
                wasmtime::ensure!(
                    guest.output.len() + bytes.len() <= MAX_OUTPUT_BYTES,
                    "output exceeds {MAX_OUTPUT_BYTES} bytes"
                );
                guest.output.extend_from_slice(bytes);
                Ok(())
            },
        )?;

        Ok(Self {
            engine,
            linker,
            timeout,
        })
    }

    pub fn execute(&mut self, module: &[u8], payload: Vec<u8>) -> anyhow::Result<Vec<u8>> {
        let module = Module::from_binary(&self.engine, module)
            .map_err(anyhow::Error::from)
            .context("invalid WASM module")?;
        let (engine, timeout) = (&self.engine, self.timeout);

        thread::scope(|scope| {
            let (finished, watchdog) = mpsc::channel::<()>();
            scope.spawn(move || {
                if let Err(RecvTimeoutError::Timeout) = watchdog.recv_timeout(timeout) {
                    engine.increment_epoch();
                }
            });
            let result = self.run(&module, payload);
            drop(finished);
            result.map_err(|error| match error.downcast_ref::<Trap>() {
                Some(Trap::Interrupt) => anyhow!("bytecode exceeded the {timeout:?} time limit"),
                _ => error.into(),
            })
        })
    }

    fn run(&self, module: &Module, payload: Vec<u8>) -> wasmtime::Result<Vec<u8>> {
        let guest = Guest {
            input: payload,
            output: Vec::new(),
            limits: StoreLimitsBuilder::new()
                .memory_size(MAX_MEMORY_BYTES)
                .table_elements(MAX_TABLE_ELEMENTS)
                .build(),
        };
        let mut store = Store::new(&self.engine, guest);
        store.limiter(|guest| &mut guest.limits);
        // The watchdog's single epoch increment ends execution, including start functions.
        store.set_epoch_deadline(1);

        let instance = self.linker.instantiate(&mut store, module)?;
        if let Some(initialize) = instance.get_func(&mut store, "_initialize") {
            initialize.typed::<(), ()>(&store)?.call(&mut store, ())?;
        }
        let status = instance
            .get_typed_func::<(), i32>(&mut store, "run")?
            .call(&mut store, ())?;
        wasmtime::ensure!(status == 0, "run returned status {status}");

        Ok(store.into_data().output)
    }
}

fn exported_memory(caller: &mut Caller<'_, Guest>) -> wasmtime::Result<Memory> {
    caller
        .get_export("memory")
        .and_then(|export| export.into_memory())
        .ok_or_else(|| wasmtime::format_err!("module must export its linear memory as `memory`"))
}

fn guest_range_mut(memory: &mut [u8], ptr: u32, len: usize) -> Option<&mut [u8]> {
    memory.get_mut(ptr as usize..)?.get_mut(..len)
}
