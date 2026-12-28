use super::{
    common::{Right, tables},
    setting::settings,
};

settings! {
    /// Path of the shunt config file clauth manages.
    "gateway.config" (Service, Path, "Gateway config") {
        right(Right::Programs), risk("The gateway sends every request where this file says."),
        was("config"),
    }

    /// Program clauth runs for the shunt gateway; unset finds it on PATH.
    "gateway.binary" (Service, Path, "Gateway program") {
        right(Right::Programs), risk("This program runs on the computer with your rights."),
        was("binary"),
    }

    /// File of environment variables for the gateway's process.
    "gateway.env_file" (Service, Path, "Gateway environment file") {
        right(Right::Programs), risk("The gateway starts with everything this file sets."),
        was("env_file"),
    }
}

tables!(settings);
