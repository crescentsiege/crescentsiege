use cs_proto::{
    ClientMessage, DecodeError, Direction, Disconnect, DisconnectReason, EncodeError, MessageInfo, Ping,
    Pong, ServerMessage, client_message_info, server_message_info,
};

pub(crate) enum Control {
    Ping(u32),
    Pong(u32),
    Disconnect(DisconnectReason),
}

pub(crate) trait Message: Send + Sync + Sized + 'static {
    const DIRECTION: Direction;

    fn id(&self) -> u16;
    fn info(id: u16) -> Option<MessageInfo>;
    fn encode_into(&self, minor: u16, out: &mut Vec<u8>) -> Result<(), EncodeError>;
    fn decode(id: u16, body: &[u8], minor: u16) -> Result<Self, DecodeError>;
    fn control(&self) -> Option<Control>;
    fn from_control(control: Control) -> Self;
}

macro_rules! impl_message {
    ($ty:ident, $direction:ident, $lookup:ident) => {
        impl Message for $ty {
            const DIRECTION: Direction = Direction::$direction;

            fn id(&self) -> u16 {
                self.id()
            }

            fn info(id: u16) -> Option<MessageInfo> {
                $lookup(id)
            }

            fn encode_into(&self, minor: u16, out: &mut Vec<u8>) -> Result<(), EncodeError> {
                self.encode_into(out, minor)
            }

            fn decode(id: u16, body: &[u8], minor: u16) -> Result<Self, DecodeError> {
                Self::decode(id, body, minor)
            }

            fn control(&self) -> Option<Control> {
                match self {
                    Self::Ping(Ping { value }) => Some(Control::Ping(*value)),
                    Self::Pong(Pong { value }) => Some(Control::Pong(*value)),
                    Self::Disconnect(Disconnect { reason, .. }) => Some(Control::Disconnect(*reason)),
                    _ => None,
                }
            }

            fn from_control(control: Control) -> Self {
                match control {
                    Control::Ping(value) => Self::Ping(Ping { value }),
                    Control::Pong(value) => Self::Pong(Pong { value }),
                    Control::Disconnect(reason) => Self::Disconnect(Disconnect {
                        reason,
                        detail: None,
                    }),
                }
            }
        }
    };
}

impl_message!(ClientMessage, ClientToServer, client_message_info);
impl_message!(ServerMessage, ServerToClient, server_message_info);
