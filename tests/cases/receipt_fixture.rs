#![allow(dead_code)]

use atelier_kernel::{ContractStatus, DomainPipeClient, KernelToDomainFrame, MessageReceipt};
use std::time::{Duration, Instant};

pub(crate) fn through_terminal(
    client: &DomainPipeClient,
    message_id: Option<&str>,
) -> Vec<KernelToDomainFrame> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut frames = Vec::new();
    loop {
        let frame = client
            .recv_frame_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|error| {
                panic!("waiting for terminal receipt {message_id:?}: {error}; frames: {frames:?}")
            });
        let done = matches!(&frame, KernelToDomainFrame::Receipt(receipt)
            if receipt.status.is_terminal() && message_id.is_none_or(|id| receipt.message_id == id));
        frames.push(frame);
        if done {
            return frames;
        }
    }
}

pub(crate) fn terminal(client: &DomainPipeClient, message_id: Option<&str>) -> MessageReceipt {
    match through_terminal(client, message_id).pop().unwrap() {
        KernelToDomainFrame::Receipt(receipt) => receipt,
        _ => unreachable!(),
    }
}

pub(crate) fn registered(client: &DomainPipeClient, id: &str) {
    let receipt = terminal(client, Some(id));
    assert_eq!(receipt.status, ContractStatus::Completed, "{receipt:?}");
}
