use super::{
    common::{Can, Right, Secret, Time, actions, events, id, reads, shapes, tables},
    notification::NotificationType,
    setting::settings,
};

id!(DeviceId);

shapes! {
    Device {
        id: DeviceId,
        rev: u64,
        name: String,
        rights: Vec<Right>,
        this: bool,
        paired: Time,
        last_seen?: Option<Time>,
        /// It has a stream open now.
        here?: bool,
        notifications?: Option<DeviceNotifications>,
        can?: Can,
    }

    DeviceNotifications {
        events: Vec<NotificationType>,
    }

    Subscription {
        endpoint: String,
        p256dh: String,
        auth: Secret,
    }
}

actions! {
    /// `local`, at the desk alone: pairs a program on this computer at once. Then `result` has its `device` and its `token`, shown once, and no code.
    action DeviceInvite = "device.invite" (on -, right Devices) {}
    with DeviceInviteInput {
        name: String,
        rights: Vec<Right>,
        minutes?: u64,
        local?: bool,
    }
    gives DeviceInviteResult {
        #[schemars(extend("x-lives" = "live"))]
        link: Option<Secret>,
        #[schemars(extend("x-lives" = "live"))]
        code: Option<Secret>,
        until: Option<Time>,
        device: Option<DeviceId>,
        #[schemars(extend("x-lives" = "live"))]
        token: Option<Secret>,
    }
    refuses DeviceInviteRefusal {
        TooMany = "too_many", RightNotHeld = "right_not_held", NoListener = "no_listener",
        AtTheDeskOnly = "at_the_desk_only",
    }

    action DeviceRename = "device.rename" (on Device, right Devices) {}
    with DeviceRenameInput {
        name: String,
    }
    refuses DeviceRenameRefusal { NameTaken = "name_taken" }
    expect ["name"]

    /// A device never gives a right it does not have.
    action DeviceSetRights = "device.set_rights" (on Device, right Devices) {}
    with DeviceSetRightsInput {
        rights: Vec<Right>,
    }
    refuses DeviceSetRightsRefusal { RightNotHeld = "right_not_held" }
    expect ["rights"]

    /// On itself alone, unless it has `devices`. null as `subscription` ends the pushes.
    action DeviceSetNotifications = "device.set_notifications" (on Device, right Read) {}
    with DeviceSetNotificationsInput {
        events: Vec<NotificationType>,
        subscription?: Option<Subscription>,
    }
    expect ["notifications.events"]

    /// Itself always, with `read` alone: its own `can` is open.
    action DeviceRemove = "device.remove" (on Device, right Devices) {}
}

settings! {
    /// How long an invitation code stays good.
    "device.invite_minutes" (Host, Number, "Invitation minutes") {
        unit("minutes"), min(1), max(60), default(5),
    }

    /// App page a pairing link opens; unset uses the single allowed origin.
    "device.app_url" (Host, Text, "Pairing page") {
        pattern("^https://"), right(Right::Programs), risk("A pairing link opens this page."),
        was("serve.app_url"),
    }

    /// Address a pairing link names behind a reverse proxy; unset uses the listener.
    "device.pair_address" (Host, Text, "Pairing address") {
        right(Right::Programs), risk("A pairing link sends devices to this address."),
        was("serve.public_address"),
    }
}

events! {
    "device.connected" (Device) {}
    "device.disconnected" (Device) {}
}

reads! {
    /// One use per code. Wrong three times: the code is void.
    "POST /pair" (open)
    takes { code: "string", name: "string" }
    gives { token: "string", device: "Id", host: "Id" }
}

tables!(actions, settings, events, reads);
