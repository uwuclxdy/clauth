use super::{
    common::{Right, tables},
    setting::settings,
};

settings! {
    /// Port the proxy listens on; fixed once its profiles use it.
    "proxy.port" (Service, Number, "Proxy port") {
        min(1), max(65_535), right(Right::Programs),
        risk("Profiles of this proxy stop working until they know the new port."),
        was("<service>.port"),
    }

    /// Program clauth runs for the proxy; unset finds it on PATH.
    "proxy.binary" (Service, Path, "Proxy program") {
        right(Right::Programs), risk("This program runs on the computer with your rights."),
        was("<service>.binary"),
    }
}

tables!(settings);
