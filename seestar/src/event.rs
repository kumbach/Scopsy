use serde_json::Value;

/// Something that happened on the control connection.
#[derive(Debug, Clone)]
pub enum Notice {
    /// Connected and authenticated (also after a reconnect).
    Connected,
    /// The connection dropped. It is re-established automatically.
    Disconnected(String),
    /// An unsolicited event from the telescope.
    Event(Event),
}

/// An unsolicited event such as `PiStatus`, `Stack` or `PlateSolve`.
#[derive(Debug, Clone)]
pub struct Event {
    pub name: String,
    /// The complete JSON message.
    pub data: Value,
}

impl Event {
    pub(crate) fn from_value(data: Value) -> Option<Self> {
        let name = data.get("Event").or_else(|| data.get("event"))?.as_str()?.to_owned();
        Some(Event { name, data })
    }

    /// `"start"`, `"working"`, `"complete"`, `"fail"`, `"cancel"`, ...
    pub fn state(&self) -> Option<&str> {
        self.data.get("state")?.as_str()
    }

    pub fn error(&self) -> Option<&str> {
        self.data.get("error")?.as_str()
    }

    pub fn code(&self) -> Option<i64> {
        self.data.get("code")?.as_i64()
    }

    pub(crate) fn is_terminal(&self) -> bool {
        matches!(self.state(), Some("complete" | "fail" | "cancel"))
    }

    /// The firmware reports each step twice: an inner frame tagged with a
    /// `page`, and an outer one that closes the whole operation.
    pub(crate) fn is_outer(&self) -> bool {
        self.data.get("page").is_none()
            && (self.data.get("route").is_some() || self.data.get("lapse_ms").is_some())
    }
}
