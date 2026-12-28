use super::{
    common::{FileRef, reads, shapes, tables},
    setting::settings,
};

shapes! {
    Stored {
        file: FileRef,
    }
}

settings! {
    /// Largest single file a device may upload, in MB.
    "uploads.max_mb" (Host, Number, "Largest file") {
        unit("MB"), min(1), max(200), default(30), was("serve.files.max_mb"),
    }

    /// How many uploaded files one message may name.
    "uploads.per_message" (Host, Number, "Files per message") {
        min(1), max(50), default(20), was("serve.files.per_prompt"),
    }

    /// Total size the upload store may hold, in MB.
    "uploads.store_mb" (Host, Number, "Store size") {
        unit("MB"), min(100), max(10_240), default(1_024), was("serve.files.store_mb"),
    }

    /// How long one upload may take, in minutes.
    "uploads.upload_minutes" (Host, Number, "Upload limit") {
        unit("minutes"), min(1), max(60), default(10), was("serve.files.upload_minutes"),
    }

    /// How long an uploaded file is kept, in hours.
    "uploads.keep_hours" (Host, Number, "Keep uploads") {
        unit("hours"), min(1), max(168), default(24), was("serve.files.keep_hours"),
    }
}

reads! {
    /// Ranges as in HTTP, here and on /file: one `Range: bytes=a-b`, 206 with Content-Range, 416 past the end; several in one request get the whole with 200. A FileRef's id is a ref too.
    "GET /blobs/{ref}" (Read) gives "the bytes, with ranges"
    "POST /uploads" (Control)
    query { name: "string" }
    takes "raw bytes; Content-Length and Content-Type needed, the latter is the file's media type"
    gives Stored
}

tables!(settings, reads);
