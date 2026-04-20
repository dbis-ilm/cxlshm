use crate::l1_api::memory_management::MemoryObject;
use crate::l1_api::memory_management::PeerID;

// TODO
// This could be implemented using rusts async/await stuff?
// Or just poll+sleep for await?

/// Send a ping message to the indicated Host
pub fn ipc_send(target: PeerID, payload: Option<MemoryObject>) {}

/// Wait until a ping message from any host is recieved
pub fn ipc_await(target: PeerID)  {
}
