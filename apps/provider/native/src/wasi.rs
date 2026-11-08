
use std::{
    fmt,
    io::{Cursor, Read},
    ops::Range,
};
use wasmtime::{
    Caller, Extern, Func, Memory, Module, Result, Store, StoreLimits, Val,
    ensure, error::Context,
};

pub const MODULE: &str = "wasi_snapshot_preview1";
const MAX_STDOUT_BYTES: usize = 16 * 1024 * 1024;

const ERRNO_SUCCESS: u32 = 0;
const ERRNO_BADF: u32 = 8;
const ERRNO_NOSYS: u32 = 52;

pub struct Host {
    pub limits: StoreLimits,
    stdin: Cursor<Vec<u8>>,
    pub stdout: Vec<u8>,
}

impl Host {
    pub fn new(limits: StoreLimits, stdin: Vec<u8>) -> Self {
        Self {
            limits,
            stdin: Cursor::new(stdin),
            stdout: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub struct Exit(pub u32);

impl fmt::Display for Exit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "WASM module exited with code {}", self.0)
    }
}

impl std::error::Error for Exit {}

pub fn imports(
    store: &mut Store<Host>,
    module: &Module,
) -> Result<Vec<Extern>> {
    module
        .imports()
        .map(|import| {
            let ty = import
                .ty()
                .func()
                .cloned()
                .context("WASI imports must be functions")?;
            let store = &mut *store;
            let func = match import.name() {
                "fd_read" => Func::wrap(store, fd_read),
                "fd_write" => Func::wrap(store, fd_write),
                "proc_exit" => Func::wrap(store, |code: u32| -> Result<()> {
                    Err(Exit(code).into())
                }),
                // Modules get no arguments or environment variables.
                "args_sizes_get" | "environ_sizes_get" => {
                    Func::wrap(store, sizes_get)
                }
                "args_get" | "environ_get" => {
                    Func::wrap(store, |_: u32, _: u32| ERRNO_SUCCESS)
                }
                _ => Func::new(store, ty, |_, _, results| {
                    if let Some(errno) = results.first_mut() {
                        *errno = Val::I32(ERRNO_NOSYS as i32);
                    }
                    Ok(())
                }),
            };
            Ok(func.into())
        })
        .collect()
}

fn fd_read(
    mut caller: Caller<'_, Host>,
    fd: u32,
    iovs: u32,
    iovs_len: u32,
    nread: u32,
) -> Result<u32> {
    if fd != 0 {
        return Ok(ERRNO_BADF);
    }
    let memory = memory(&mut caller)?;
    let (data, host) = memory.data_and_store_mut(&mut caller);
    let mut total = 0;
    for index in 0..iovs_len {
        let buffer = iovec(data, iovs, index)?;
        total += host.stdin.read(&mut data[buffer])?;
    }
    write_u32(data, nread, total as u32)?;
    Ok(ERRNO_SUCCESS)
}

fn fd_write(
    mut caller: Caller<'_, Host>,
    fd: u32,
    iovs: u32,
    iovs_len: u32,
    nwritten: u32,
) -> Result<u32> {
    if fd != 1 {
        return Ok(ERRNO_BADF);
    }
    let memory = memory(&mut caller)?;
    let (data, host) = memory.data_and_store_mut(&mut caller);
    let mut total: usize = 0;
    for index in 0..iovs_len {
        let bytes = &data[iovec(data, iovs, index)?];
        ensure!(
            host.stdout.len() + bytes.len() <= MAX_STDOUT_BYTES,
            "stdout exceeds 16 MiB"
        );
        host.stdout.extend_from_slice(bytes);
        total += bytes.len();
    }
    write_u32(data, nwritten, total as u32)?;
    Ok(ERRNO_SUCCESS)
}

fn sizes_get(
    mut caller: Caller<'_, Host>,
    count: u32,
    size: u32,
) -> Result<u32> {
    let data = memory(&mut caller)?.data_mut(&mut caller);
    write_u32(data, count, 0)?;
    write_u32(data, size, 0)?;
    Ok(ERRNO_SUCCESS)
}

fn memory(caller: &mut Caller<'_, Host>) -> Result<Memory> {
    caller
        .get_export("memory")
        .and_then(Extern::into_memory)
        .context("WASI modules must export their memory")
}

fn iovec(data: &[u8], iovs: u32, index: u32) -> Result<Range<usize>> {
    let entry = iovs as usize + index as usize * 8;
    let fields = data
        .get(entry..entry + 8)
        .context("WASI pointer out of bounds")?;
    let start = u32::from_le_bytes(fields[..4].try_into()?) as usize;
    let end = start + u32::from_le_bytes(fields[4..].try_into()?) as usize;
    ensure!(end <= data.len(), "WASI buffer out of bounds");
    Ok(start..end)
}

fn write_u32(data: &mut [u8], pointer: u32, value: u32) -> Result<()> {
    let pointer = pointer as usize;
    data.get_mut(pointer..pointer + 4)
        .context("WASI pointer out of bounds")?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}
