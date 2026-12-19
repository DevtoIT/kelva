mod backend;
mod base;
mod frontend;
mod tasks;

pub(crate) use self::backend::generate_backend_files;
pub(crate) use self::base::generate_base_files;
pub(crate) use self::frontend::generate_frontend_files;
pub(crate) use self::tasks::{generate_task_files, get_primary_command};
