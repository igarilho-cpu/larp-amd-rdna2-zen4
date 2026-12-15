//! Frame generation's copies of the title's depth and motion vectors, taken
//! by a compute pass of ours instead of `CopyResource`
//! ([`crate::dlssfg::dispatched`]).
//!
//! With `LARP_KEEP_SRV_LAYOUT=1` the title's textures keep their exact shader
//! read layout (DCC/HTILE stays intact on RDNA), and that layout does not hold
//! a copy's read. Bracketing a copy needs the layout each texture is in, which
//! the command list only knows when the title put its barrier in that same
//! list. GTA VI nearly always puts them in an earlier one, so the copy was
//! skipped for about nine frames in ten and those frames were presented with
//! nothing generated to them.
//!
//! The upscaler has just read both textures through shader views at this very
//! point of the list, so a shader read needs no barrier and no knowledge of
//! the layout: the pass loads each texel and stores it in a texture of ours.
//!
//! The views live in a heap of the copies' own. A pair of copies is written
//! again only once no list and no present holds it
//! (`crate::dlssfg` `copy_slot`), and its views with it.

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::HostList;

const GROUP: u32 = 8;
/// A texture's read view and its copy's write view, for each of the two.
const VIEWS: u32 = 4;

/// Loads past the read texture give 0 and stores past the written one go
/// nowhere, so the groups over the edge need no test.
const SOURCE: &str = r#"
Texture2D<float4> g_from : register(t0);
RWTexture2D<float4> g_to : register(u0);

[numthreads(8, 8, 1)]
void main(uint3 at : SV_DispatchThreadID) {
    g_to[at.xy] = g_from.Load(int3(at.xy, 0));
}
"#;

/// How one texture is read and what its copy is made as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Way {
    read: DXGI_FORMAT,
    pub(crate) copy: DXGI_FORMAT,
}

/// Depth, read through the depth plane's shader view of its typeless format
/// (a depth texture that shaders read is made typeless,
/// `crate::resource::DEPTH_FORMATS`); `None` for a format shaders cannot read.
fn depth_way(format: DXGI_FORMAT) -> Option<Way> {
    let read = match format {
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_R32_FLOAT => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_R24_UNORM_X8_TYPELESS => DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_R16_UNORM => DXGI_FORMAT_R16_UNORM,
        _ => return None,
    };
    Some(Way { read, copy: DXGI_FORMAT_R32_FLOAT })
}

/// Motion vectors, in their own format (`title`, the title's, where the host
/// texture is typeless); `None` for one that is not of at least two channels
/// a shader reads as floats.
fn vectors_way(format: DXGI_FORMAT, title: Option<u32>) -> Option<Way> {
    [Some(format), title.map(|f| DXGI_FORMAT(f as i32))]
        .into_iter()
        .flatten()
        .find(|f| {
            matches!(
                *f,
                DXGI_FORMAT_R16G16_FLOAT
                    | DXGI_FORMAT_R16G16_SNORM
                    | DXGI_FORMAT_R16G16_UNORM
                    | DXGI_FORMAT_R32G32_FLOAT
                    | DXGI_FORMAT_R16G16B16A16_FLOAT
                    | DXGI_FORMAT_R32G32B32A32_FLOAT
            )
        })
        .map(|f| Way { read: f, copy: f })
}

/// Our copy of `desc` made as `copy`: the first level alone, which the pass
/// writes. `None` for a texture the pass does not read (an array, samples).
fn copy_desc(desc: &D3D12_RESOURCE_DESC, copy: DXGI_FORMAT) -> Option<D3D12_RESOURCE_DESC> {
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || desc.DepthOrArraySize != 1 || desc.SampleDesc.Count != 1 {
        return None;
    }
    Some(D3D12_RESOURCE_DESC {
        Alignment: 0,
        MipLevels: 1,
        Format: copy,
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..*desc
    })
}

/// How the pass takes a frame's depth and motion vectors, and the copies to
/// make for it; `None` where it cannot (the caller copies as before).
pub(crate) fn plan(
    device: &ID3D12Device,
    depth: &D3D12_RESOURCE_DESC,
    vectors: &D3D12_RESOURCE_DESC,
    vectors_title: Option<u32>,
) -> Option<([Way; 2], [D3D12_RESOURCE_DESC; 2])> {
    let ways = [depth_way(depth.Format)?, vectors_way(vectors.Format, vectors_title)?];
    let copies = [copy_desc(depth, ways[0].copy)?, copy_desc(vectors, ways[1].copy)?];
    (pass(device).is_some() && ways.iter().all(|way| crate::sharpen::usable(device, way.copy))).then_some((ways, copies))
}

struct Pass {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        Pass::new(device)
            .inspect(|_| tracing::info!("frame generation: depth and motion vectors are taken by a compute pass (LARP_KEEP_SRV_LAYOUT=1)"))
            .inspect_err(|e| tracing::warn!("frame generation: no compute pass for its inputs ({e}); they are copied where their layouts are known"))
            .ok()
    })
    .as_ref()
}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        use windows::core::s;
        let range = |kind, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1)];
        let params = [D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: ranges.len() as u32,
                    pDescriptorRanges: ranges.as_ptr(),
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        }];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 0,
            pStaticSamplers: std::ptr::null(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1"))?;
        // SAFETY: the descriptions point at live parameters, ranges, code and
        // root signature; the blob's bytes are used before it is dropped.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let pipeline = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })?;
            Ok(Pass { root, pipeline })
        }
    }
}

/// A heap for one pair of copies' views.
pub(crate) fn views(device: &ID3D12Device) -> Option<ID3D12DescriptorHeap> {
    // SAFETY: plain creation of a shader-visible heap.
    unsafe {
        device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: VIEWS,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        })
    }
    .ok()
}

/// Records the pass into `list`, where the title's two textures are in a
/// layout shaders read. Our copies (`to`) rest in `rest` before and after.
/// `views` is the copies' own heap, which nothing on the card reads now. The
/// list is left with our heap, root signature and pipeline
/// ([`crate::draw::State::after_foreign`] is the caller's).
pub(crate) fn record(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    views: &ID3D12DescriptorHeap,
    from: [&ID3D12Resource; 2],
    to: [&ID3D12Resource; 2],
    ways: [Way; 2],
    rest: D3D12_RESOURCE_STATES,
) -> bool {
    let Some(pass) = pass(device) else { return false };
    let written = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    // SAFETY: an open list; live textures; views of formats `plan` checked,
    // in a heap of ours nothing on the card reads.
    unsafe {
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        let (cpu, gpu) = (views.GetCPUDescriptorHandleForHeapStart().ptr, views.GetGPUDescriptorHandleForHeapStart().ptr);
        list.ResourceBarrier(&to.map(|t| crate::host::transition(t, rest, written)));
        list.SetDescriptorHeaps(&[Some(views.clone())]);
        list.SetComputeRootSignature(&pass.root);
        list.SetPipelineState(&pass.pipeline);
        for i in 0..2 {
            let at = i as u32 * 2;
            let place = |n: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu + ((at + n) * step) as usize };
            let read = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: ways[i].read,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
                },
            };
            let write = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: ways[i].copy,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
            };
            device.CreateShaderResourceView(from[i], Some(&read), place(0));
            crate::shows::wrote(place(0), Some(from[i]), "as frame generation's view of the frame's depth or motion vectors");
            device.CreateUnorderedAccessView(to[i], None::<&ID3D12Resource>, Some(&write), place(1));
            crate::shows::wrote(place(1), Some(to[i]), "as frame generation's copy of the frame's depth or motion vectors");
            let size = to[i].GetDesc();
            list.SetComputeRootDescriptorTable(0, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu + u64::from(at * step) });
            list.Dispatch((size.Width as u32).div_ceil(GROUP), size.Height.div_ceil(GROUP), 1);
        }
        list.ResourceBarrier(&to.map(|t| crate::host::transition(t, written, rest)));
    }
    true
}

/// [`record`] into a title's list, named for the card's times.
pub(crate) fn record_in(
    device: &ID3D12Device,
    list: &HostList,
    views: &ID3D12DescriptorHeap,
    from: [&ID3D12Resource; 2],
    to: [&ID3D12Resource; 2],
    ways: [Way; 2],
    rest: D3D12_RESOURCE_STATES,
) -> bool {
    crate::cardzones::own(list, "layer: frame generation's depth and motion vectors");
    record(device, &list.list, views, from, to, ways, rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texture(format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 963,
            Height: 541,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: flags,
            ..Default::default()
        }
    }

    #[test]
    fn the_shader_compiles() {
        use windows::core::s;
        let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1")).expect("the pass compiles");
        assert!(code.len() > 64);
    }

    #[test]
    fn depth_is_read_by_its_depth_plane_and_kept_as_a_float() {
        for (format, read) in [
            (DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_R32_FLOAT),
            (DXGI_FORMAT_R32G8X24_TYPELESS, DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS),
            (DXGI_FORMAT_R24G8_TYPELESS, DXGI_FORMAT_R24_UNORM_X8_TYPELESS),
            (DXGI_FORMAT_R16_TYPELESS, DXGI_FORMAT_R16_UNORM),
        ] {
            assert_eq!(depth_way(format), Some(Way { read, copy: DXGI_FORMAT_R32_FLOAT }));
        }
        // No shader view can be made of these: copied as before.
        for format in [DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_D24_UNORM_S8_UINT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT] {
            assert_eq!(depth_way(format), None);
        }
    }

    #[test]
    fn vectors_keep_their_format_and_a_typeless_one_takes_the_titles() {
        let same = |f| Some(Way { read: f, copy: f });
        assert_eq!(vectors_way(DXGI_FORMAT_R16G16_FLOAT, None), same(DXGI_FORMAT_R16G16_FLOAT));
        let title = Some(DXGI_FORMAT_R16G16_FLOAT.0 as u32);
        assert_eq!(vectors_way(DXGI_FORMAT_R16G16_TYPELESS, title), same(DXGI_FORMAT_R16G16_FLOAT));
        assert_eq!(vectors_way(DXGI_FORMAT_R16G16_TYPELESS, None), None);
        assert_eq!(vectors_way(DXGI_FORMAT_R16G16_UINT, None), None);
        assert_eq!(vectors_way(DXGI_FORMAT_R16_FLOAT, None), None);
    }

    #[test]
    fn a_copy_is_one_written_level_and_arrays_or_samples_are_left_alone() {
        let depth = D3D12_RESOURCE_DESC {
            MipLevels: 5,
            ..texture(DXGI_FORMAT_R32_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)
        };
        let copy = copy_desc(&depth, DXGI_FORMAT_R32_FLOAT).expect("a plain texture");
        assert_eq!((copy.Width, copy.Height, copy.MipLevels), (963, 541, 1));
        assert_eq!(copy.Format, DXGI_FORMAT_R32_FLOAT);
        // (A depth texture cannot also be one a shader writes.)
        assert_eq!(copy.Flags, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        assert!(copy_desc(&D3D12_RESOURCE_DESC { DepthOrArraySize: 2, ..depth }, DXGI_FORMAT_R32_FLOAT).is_none());
        let samples = DXGI_SAMPLE_DESC { Count: 4, Quality: 0 };
        assert!(copy_desc(&D3D12_RESOURCE_DESC { SampleDesc: samples, ..depth }, DXGI_FORMAT_R32_FLOAT).is_none());
    }

    /// The pass on the PC's card: both textures come out bit for bit, at a
    /// size no group divides.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn gpu_copies_match_bit_for_bit() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

        const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

        fn made(device: &ID3D12Device, heap: D3D12_HEAP_TYPE, desc: &D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
            let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
            let mut out = None;
            // SAFETY: valid descriptions; `out` takes the made resource.
            unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut out) }.expect("resource");
            out.expect("resource")
        }
        fn buffer(device: &ID3D12Device, heap: D3D12_HEAP_TYPE, size: u64, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            made(device, heap, &desc, state)
        }
        fn at(resource: &ID3D12Resource, footprint: Option<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>) -> D3D12_TEXTURE_COPY_LOCATION {
            let (kind, place) = match footprint {
                Some(f) => (D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: f }),
                None => (D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 }),
            };
            D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: borrows the live resource through the recording.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Type: kind,
                Anonymous: place,
            }
        }

        // SAFETY: every object lives until the fence has passed.
        unsafe {
            let mut device = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).expect("D3D12 device");
            let device: ID3D12Device = device.expect("D3D12 device");
            let descs = [
                texture(DXGI_FORMAT_R32_TYPELESS, D3D12_RESOURCE_FLAG_NONE),
                texture(DXGI_FORMAT_R16G16_FLOAT, D3D12_RESOURCE_FLAG_NONE),
            ];
            let (ways, copies) = plan(&device, &descs[0], &descs[1], None).expect("the pass takes these formats");
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                .expect("queue");
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("allocator");
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).expect("list");

            let mut seed = 0x9e37_79b9u32;
            let mut next = || {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed
            };
            let (mut from, mut to, mut sent, mut uploads, mut reads) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for i in 0..2 {
                let mut foot = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
                let mut size = 0u64;
                device.GetCopyableFootprints(&descs[i], 0, 1, 0, Some(&mut foot), None, None, Some(&mut size));
                let pitch = foot.Footprint.RowPitch as usize;
                let mut texels = Vec::new();
                for _ in 0..963 * 541 {
                    texels.push(if i == 0 {
                        // A depth, 0 to 1.
                        ((next() >> 8) as f32 / 16_777_216.0).to_bits()
                    } else {
                        // Two halves, neither infinite nor not a number.
                        next() & 0xBBFF_BBFF
                    });
                }
                let upload = buffer(&device, D3D12_HEAP_TYPE_UPLOAD, size, D3D12_RESOURCE_STATE_GENERIC_READ);
                let mut ptr = std::ptr::null_mut();
                upload.Map(0, None, Some(&mut ptr)).expect("map");
                for (y, row) in texels.chunks(963).enumerate() {
                    std::ptr::copy_nonoverlapping(row.as_ptr().cast::<u8>(), ptr.cast::<u8>().add(y * pitch), 963 * 4);
                }
                upload.Unmap(0, None);
                let source = made(&device, D3D12_HEAP_TYPE_DEFAULT, &descs[i], D3D12_RESOURCE_STATE_COPY_DEST);
                list.CopyTextureRegion(&at(&source, None), 0, 0, 0, &at(&upload, Some(foot)), None);
                list.ResourceBarrier(&[crate::host::transition(&source, D3D12_RESOURCE_STATE_COPY_DEST, REST)]);
                from.push(source);
                to.push(made(&device, D3D12_HEAP_TYPE_DEFAULT, &copies[i], REST));
                reads.push((buffer(&device, D3D12_HEAP_TYPE_READBACK, size, D3D12_RESOURCE_STATE_COPY_DEST), foot, pitch));
                uploads.push(upload);
                sent.push(texels);
            }
            let views = views(&device).expect("heap");
            assert!(record(&device, &list, &views, [&from[0], &from[1]], [&to[0], &to[1]], ways, REST));
            for i in 0..2 {
                list.ResourceBarrier(&[crate::host::transition(&to[i], REST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                list.CopyTextureRegion(&at(&reads[i].0, Some(reads[i].1)), 0, 0, 0, &at(&to[i], None), None);
            }
            list.Close().expect("the list closes");
            let run: ID3D12CommandList = windows::core::Interface::cast(&list).expect("list");
            queue.ExecuteCommandLists(&[Some(run)]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("fence");
            queue.Signal(&fence, 1).expect("signal");
            let event = CreateEventW(None, false, false, None).expect("event");
            fence.SetEventOnCompletion(1, event).expect("wait");
            WaitForSingleObject(event, INFINITE);
            device.GetDeviceRemovedReason().expect("the card ran it");
            for i in 0..2 {
                let (read, _, pitch) = &reads[i];
                let mut ptr = std::ptr::null_mut();
                read.Map(0, None, Some(&mut ptr)).expect("map");
                for (y, row) in sent[i].chunks(963).enumerate() {
                    let got = std::slice::from_raw_parts(ptr.cast::<u8>().add(y * pitch).cast::<u32>(), 963);
                    assert_eq!(got, row, "texture {i}, row {y}");
                }
                read.Unmap(0, None);
            }
        }
    }
}
