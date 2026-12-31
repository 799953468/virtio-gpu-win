//! Shared VirGL2 packet-boundary chunked command-stream submission helper.
//!
//! Splits large `VirglEncoder` streams strictly on VirGL packet boundaries (`(cmd0 >> 16) + 1`)
//! so `virglrenderer` never sees a truncated packet across escape chunks.

use virtio_gpu_proto::virgl::VirglEncoder;

use crate::transport::{escape_submit_3d_dwords, EscapeTransport};

/// Maximum VirGL DWORDs per single `Submit3d` escape chunk (256 KiB).
pub const VIRGL_MAX_SUBMIT_DWORDS: usize = 64 * 1024;

/// Flushes all encoded VirGL DWORDs from `encoder` to `ctx_id`, splitting safely on packet
/// boundaries when the stream exceeds `VIRGL_MAX_SUBMIT_DWORDS`. Returns the latest fence ID.
pub fn flush_virgl_encoder_chunked(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
    encoder: &mut VirglEncoder,
    prev_fence: u64,
) -> Result<u64, viogpu_abi::ViogpuStatus> {
    if ctx_id == 0 || encoder.is_empty() {
        return Ok(prev_fence);
    }
    let dwords = core::mem::take(encoder);
    let slice = dwords.as_dwords();
    let mut last_fence = prev_fence;
    if slice.len() <= VIRGL_MAX_SUBMIT_DWORDS {
        let f = escape_submit_3d_dwords(transport, ctx_id, slice)?;
        if f != 0 {
            last_fence = f;
        }
        return Ok(last_fence);
    }

    let mut start = 0usize;
    while start < slice.len() {
        let mut end = start;
        while end < slice.len() {
            let pkt_len = (((slice[end] >> 16) & 0xffff) as usize).saturating_add(1);
            if end > start && (end - start + pkt_len) > VIRGL_MAX_SUBMIT_DWORDS {
                break;
            }
            end = (end + pkt_len).min(slice.len());
        }
        if end == start {
            break;
        }
        let f = escape_submit_3d_dwords(transport, ctx_id, &slice[start..end])?;
        if f != 0 {
            last_fence = f;
        }
        start = end;
    }
    Ok(last_fence)
}
