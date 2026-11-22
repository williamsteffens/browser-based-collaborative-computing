pub mod blobs;
pub mod coordination;
pub mod job;
pub mod modules;
pub mod programs;
pub mod providers;
pub mod work;

#[derive(Debug)]
pub enum ServiceError {
    InvalidRequest(&'static str),
    PayloadTooLarge(&'static str),
    NotFound,
    Conflict,
    Internal,
}
