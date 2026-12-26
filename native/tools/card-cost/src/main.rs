//! What single things cost the card: microseconds of each of 400 in a row, the least of seven runs. (Waits, changes of layout, arguments of the
//! card's, a draw behind a dispatch.) It is a program by itself, for people: `cargo run --release` in this folder, with nothing else on the card.
use std::mem::{ManuallyDrop, transmute_copy};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, PCSTR, s};
const N: u32 = 400;
type L = ID3D12GraphicsCommandList7;
type Way = (D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS, D3D12_BARRIER_LAYOUT);
const ANYONE: Way = (D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_ACCESS_COMMON, D3D12_BARRIER_LAYOUT_COMMON);
const WRITTEN: Way = (
    D3D12_BARRIER_SYNC_ALL_SHADING,
    D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
    D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS,
);
const RT: Way = (
    D3D12_BARRIER_SYNC_RENDER_TARGET,
    D3D12_BARRIER_ACCESS_RENDER_TARGET,
    D3D12_BARRIER_LAYOUT_RENDER_TARGET,
);
fn code(text: &str, entry: PCSTR, target: PCSTR) -> ID3DBlob {
    let (mut out, mut why) = (None, None);
    unsafe {
        if D3DCompile(
            text.as_ptr().cast(),
            text.len(),
            None,
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut out,
            Some(&mut why),
        )
        .is_err()
        {
            let b = why.unwrap();
            panic!(
                "{}",
                String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer().cast(), b.GetBufferSize()))
            );
        }
    }
    out.unwrap()
}
fn bytes(b: &ID3DBlob) -> D3D12_SHADER_BYTECODE {
    unsafe {
        D3D12_SHADER_BYTECODE {
            pShaderBytecode: b.GetBufferPointer(),
            BytecodeLength: b.GetBufferSize(),
        }
    }
}
struct Card {
    d: ID3D12Device10,
    q: ID3D12CommandQueue,
    a: ID3D12CommandAllocator,
    f: ID3D12Fence,
    at: std::cell::Cell<u64>,
    marks: ID3D12QueryHeap,
    back: ID3D12Resource,
    rate: f64,
}
impl Card {
    fn buffer(&self, kind: D3D12_HEAP_TYPE, size: u64, write: bool) -> ID3D12Resource {
        let h = D3D12_HEAP_PROPERTIES {
            Type: kind,
            ..Default::default()
        };
        let flags = if write {
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
        } else {
            D3D12_RESOURCE_FLAG_NONE
        };
        let desc = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        };
        let mut r: Option<ID3D12Resource> = None;
        unsafe {
            self.d.CreateCommittedResource3(
                &h,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_BARRIER_LAYOUT_UNDEFINED,
                None,
                None,
                None,
                &mut r,
            )
        }
        .unwrap();
        r.unwrap()
    }
    fn texture(&self, w: u32, h: u32, format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS) -> ID3D12Resource {
        let p = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: w.into(),
            Height: h,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: flags,
            ..Default::default()
        };
        let mut r: Option<ID3D12Resource> = None;
        unsafe {
            self.d.CreateCommittedResource3(
                &p,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_BARRIER_LAYOUT_COMMON,
                None,
                None,
                None,
                &mut r,
            )
        }
        .unwrap();
        r.unwrap()
    }
    /// The least of several runs, in microseconds for one of N.
    fn time(&self, begin: &dyn Fn(&L), each: &dyn Fn(&L, u32), end: &dyn Fn(&L)) -> f64 {
        let mut least = f64::MAX;
        for _ in 0..7 {
            unsafe {
                self.a.Reset().unwrap();
                let l: L = self.d.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &self.a, None).unwrap();
                begin(&l);
                barrier(&l, true, &[]);
                l.EndQuery(&self.marks, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                for i in 0..N {
                    each(&l, i)
                }
                barrier(&l, true, &[]);
                l.EndQuery(&self.marks, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                end(&l);
                l.ResolveQueryData(&self.marks, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &self.back, 0);
                l.Close().unwrap();
                self.q.ExecuteCommandLists(&[Some(l.cast().unwrap())]);
                self.at.set(self.at.get() + 1);
                self.q.Signal(&self.f, self.at.get()).unwrap();
                self.f.SetEventOnCompletion(self.at.get(), Default::default()).unwrap();
                self.d.GetDeviceRemovedReason().unwrap();
                let mut p = std::ptr::null_mut();
                self.back.Map(0, None, Some(&mut p)).unwrap();
                let t = p.cast::<[u64; 2]>().read();
                self.back.Unmap(0, None);
                least = least.min((t[1] - t[0]) as f64 / self.rate * 1e6 / f64::from(N));
            }
        }
        least
    }
}
fn change(r: &ID3D12Resource, from: Way, to: Way) -> D3D12_TEXTURE_BARRIER {
    D3D12_TEXTURE_BARRIER {
        SyncBefore: from.0,
        SyncAfter: to.0,
        AccessBefore: from.1,
        AccessAfter: to.1,
        LayoutBefore: from.2,
        LayoutAfter: to.2,
        pResource: unsafe { transmute_copy(r) },
        Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE {
            IndexOrFirstMipLevel: u32::MAX,
            ..Default::default()
        },
        Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
    }
}
fn barrier(l: &L, all: bool, textures: &[D3D12_TEXTURE_BARRIER]) {
    let g = D3D12_GLOBAL_BARRIER {
        SyncBefore: ANYONE.0,
        SyncAfter: ANYONE.0,
        AccessBefore: ANYONE.1,
        AccessAfter: ANYONE.1,
    };
    let mut groups = Vec::new();
    if all {
        groups.push(D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &g },
        })
    }
    if !textures.is_empty() {
        groups.push(D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: textures.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 {
                pTextureBarriers: textures.as_ptr(),
            },
        })
    }
    unsafe { l.Barrier(&groups) }
}
fn main() {
    let mut d: Option<ID3D12Device10> = None;
    unsafe {
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut d).unwrap();
        let d = d.unwrap();
        let q: ID3D12CommandQueue = d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
        let mut marks: Option<ID3D12QueryHeap> = None;
        d.CreateQueryHeap(
            &D3D12_QUERY_HEAP_DESC {
                Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                Count: 2,
                NodeMask: 0,
            },
            &mut marks,
        )
        .unwrap();
        let h = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 256,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut back: Option<ID3D12Resource> = None;
        d.CreateCommittedResource(&h, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)
            .unwrap();
        let c = Card {
            rate: q.GetTimestampFrequency().unwrap() as f64,
            a: d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap(),
            f: d.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
            at: Default::default(),
            marks: marks.unwrap(),
            back: back.unwrap(),
            d,
            q,
        };
        // One signature: a buffer to write, one to read, four words, a table of views of its own.
        let p = |kind, register| D3D12_ROOT_PARAMETER {
            ParameterType: kind,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR {
                    ShaderRegister: register,
                    RegisterSpace: 0,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let words = D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: 0,
                    Num32BitValues: 4,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let all = [p(D3D12_ROOT_PARAMETER_TYPE_UAV, 0), p(D3D12_ROOT_PARAMETER_TYPE_SRV, 0), words];
        let root = |n: usize| -> ID3D12RootSignature {
            let desc = D3D12_ROOT_SIGNATURE_DESC {
                NumParameters: n as u32,
                pParameters: all.as_ptr(),
                ..Default::default()
            };
            let mut blob: Option<ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).unwrap();
            let b = blob.unwrap();
            c.d.CreateRootSignature(0, std::slice::from_raw_parts(b.GetBufferPointer().cast(), b.GetBufferSize()))
                .unwrap()
        };
        let (sig, other) = (root(3), root(1));
        let compute = |text: &str, sig: &ID3D12RootSignature| -> ID3D12PipelineState {
            let cs = code(text, s!("main"), s!("cs_5_0"));
            let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: ManuallyDrop::new(Some(sig.clone())),
                CS: bytes(&cs),
                ..Default::default()
            };
            let made = c.d.CreateComputePipelineState(&desc).unwrap();
            ManuallyDrop::drop(&mut desc.pRootSignature);
            made
        };
        let work = |turns: u32| {
            format!(
                "RWStructuredBuffer<uint> o : register(u0); [numthreads(8, 8, 1)] void main(uint3 i : SV_DispatchThreadID) {{ uint v = i.x * 3 + i.y; [loop] for (uint n = 0; n < {turns}; n++) v = v * 1664525 + 1013904223; o[(i.x + i.y * 64) & 4095] = v; }}"
            )
        };
        let (one, two, foreign) = (compute(&work(24), &sig), compute(&work(25), &sig), compute(&work(26), &other));
        // A small triangle into a small target.
        let text = "float4 vs(uint i : SV_VertexID) : SV_Position { return float4(i == 1 ? 0.2 : 0, i == 2 ? 0.2 : 0, 0.5, 1); } float4 ps() : SV_Target { return 0.5; }";
        let (vs, ps) = (code(text, s!("vs"), s!("vs_5_0")), code(text, s!("ps"), s!("ps_5_0")));
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: ManuallyDrop::new(Some(sig.clone())),
            VS: bytes(&vs),
            PS: bytes(&ps),
            SampleMask: u32::MAX,
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        desc.RasterizerState = D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_NONE,
            ..Default::default()
        };
        desc.BlendState.RenderTarget[0].RenderTargetWriteMask = 15;
        desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
        let draw: ID3D12PipelineState = c.d.CreateGraphicsPipelineState(&desc).unwrap();
        ManuallyDrop::drop(&mut desc.pRootSignature);
        let small = c.texture(256, 256, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
        let views: ID3D12DescriptorHeap =
            c.d.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 1,
                ..Default::default()
            })
            .unwrap();
        let rtv = views.GetCPUDescriptorHandleForHeapStart();
        c.d.CreateRenderTargetView(&small, None, rtv);
        let out = c.buffer(D3D12_HEAP_TYPE_DEFAULT, 65536, true);
        // Arguments: groups 1 1 1, and none at 0x8000.
        let there = c.buffer(D3D12_HEAP_TYPE_GPU_UPLOAD, 65536, false);
        let away = c.buffer(D3D12_HEAP_TYPE_UPLOAD, 65536, false);
        for b in [&there, &away] {
            let mut p = std::ptr::null_mut();
            b.Map(0, None, Some(&mut p)).unwrap();
            for i in 0..4096 {
                p.cast::<u32>().add(i).write_volatile(1)
            }
            for i in 0..4096 {
                p.cast::<u32>().add(8192 + i).write_volatile(0)
            }
        }
        let signature = |kind, stride| -> ID3D12CommandSignature {
            let a = [D3D12_INDIRECT_ARGUMENT_DESC {
                Type: kind,
                ..Default::default()
            }];
            let mut made: Option<ID3D12CommandSignature> = None;
            c.d.CreateCommandSignature(
                &D3D12_COMMAND_SIGNATURE_DESC {
                    ByteStride: stride,
                    NumArgumentDescs: 1,
                    pArgumentDescs: a.as_ptr(),
                    NodeMask: 0,
                },
                None,
                &mut made,
            )
            .unwrap();
            made.unwrap()
        };
        let (groups, vertices) = (
            signature(D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, 12),
            signature(D3D12_INDIRECT_ARGUMENT_TYPE_DRAW, 16),
        );
        let set = |l: &L| {
            l.SetComputeRootSignature(&sig);
            l.SetPipelineState(&one);
            l.SetComputeRootUnorderedAccessView(0, out.GetGPUVirtualAddress());
            l.SetComputeRootShaderResourceView(1, there.GetGPUVirtualAddress());
            l.SetGraphicsRootSignature(&sig);
            l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            l.RSSetViewports(&[D3D12_VIEWPORT {
                Width: 256.0,
                Height: 256.0,
                MaxDepth: 1.0,
                ..Default::default()
            }]);
            l.RSSetScissorRects(&[windows::Win32::Foundation::RECT {
                right: 256,
                bottom: 256,
                ..Default::default()
            }]);
            barrier(l, false, &[change(&small, ANYONE, RT)]);
            l.OMSetRenderTargets(1, Some(&rtv), false, None);
        };
        let done = |l: &L| barrier(l, false, &[change(&small, RT, ANYONE)]);
        let say = |name: &str, each: &dyn Fn(&L, u32)| println!("{:8.3} us  {name}", c.time(&set, each, &done));
        println!("one small group each:");
        say("a dispatch", &|l, _| l.Dispatch(1, 1, 1));
        say("a dispatch, and a wait for all before it", &|l, _| {
            barrier(l, true, &[]);
            l.Dispatch(1, 1, 1)
        });
        say("arguments of the card's", &|l, _| l.ExecuteIndirect(&groups, 1, &there, 0, None, 0));
        say("arguments of the card's, in the PC's memory", &|l, _| {
            l.ExecuteIndirect(&groups, 1, &away, 0, None, 0)
        });
        say("arguments of the card's, others each", &|l, i| {
            l.ExecuteIndirect(&groups, 1, &there, u64::from(i % 256 * 64), None, 0)
        });
        say("arguments of the card's, and a wait", &|l, _| {
            barrier(l, true, &[]);
            l.ExecuteIndirect(&groups, 1, &there, 0, None, 0)
        });
        say("arguments of the card's that say none", &|l, _| {
            l.ExecuteIndirect(&groups, 1, &there, 0x8000, None, 0)
        });
        say("arguments of the card's that say none, and a wait", &|l, _| {
            barrier(l, true, &[]);
            l.ExecuteIndirect(&groups, 1, &there, 0x8000, None, 0)
        });
        say("a dispatch of none", &|l, _| l.Dispatch(0, 1, 1));
        say("eight dispatches in one call for arguments", &|l, _| {
            l.ExecuteIndirect(&groups, 8, &there, 0, None, 0)
        });
        say("another pipeline each", &|l, i| {
            l.SetPipelineState(if i & 1 == 0 { &one } else { &two });
            l.Dispatch(1, 1, 1)
        });
        say("another pipeline and signature each", &|l, i| {
            if i & 1 == 0 {
                l.SetComputeRootSignature(&sig);
                l.SetPipelineState(&one)
            } else {
                l.SetComputeRootSignature(&other);
                l.SetPipelineState(&foreign)
            }
            l.SetComputeRootUnorderedAccessView(0, out.GetGPUVirtualAddress());
            l.Dispatch(1, 1, 1)
        });
        say("other words each", &|l, i| {
            l.SetComputeRoot32BitConstants(2, 4, [i; 4].as_ptr().cast(), 0);
            l.Dispatch(1, 1, 1)
        });
        println!("small triangles:");
        let shows = |l: &L, i: u32| {
            if i == 0 {
                l.SetPipelineState(&draw)
            }
        };
        say("a draw", &|l, i| {
            shows(l, i);
            l.DrawInstanced(3, 1, 0, 0)
        });
        say("a draw, and a wait", &|l, i| {
            shows(l, i);
            barrier(l, true, &[]);
            l.DrawInstanced(3, 1, 0, 0)
        });
        say("a draw by arguments of the card's", &|l, i| {
            shows(l, i);
            l.ExecuteIndirect(&vertices, 1, &there, 0, None, 0)
        });
        say("a draw by arguments that say none", &|l, i| {
            shows(l, i);
            l.ExecuteIndirect(&vertices, 1, &there, 0x8000, None, 0)
        });
        say("a draw and a dispatch", &|l, _| {
            l.SetPipelineState(&draw);
            l.DrawInstanced(3, 1, 0, 0);
            l.SetPipelineState(&one);
            l.Dispatch(1, 1, 1)
        });
        say("a draw, a wait, a dispatch, a wait", &|l, _| {
            l.SetPipelineState(&draw);
            l.DrawInstanced(3, 1, 0, 0);
            barrier(l, true, &[]);
            l.SetPipelineState(&one);
            l.Dispatch(1, 1, 1);
            barrier(l, true, &[])
        });
        println!(
            "a dispatch, and textures that change to written, a dispatch, and back (the change of one is half of what is over a dispatch with a wait):"
        );
        for (w, h) in [(64, 64), (1280, 720), (3840, 2160)] {
            let of: Vec<ID3D12Resource> = (0..if w == 3840 { 8 } else { 32 })
                .map(|_| c.texture(w, h, DXGI_FORMAT_R16G16B16A16_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS))
                .collect();
            for count in [1usize, 8, 32] {
                if count > of.len() {
                    continue;
                }
                let there: Vec<_> = of[..count].iter().map(|t| change(t, ANYONE, WRITTEN)).collect();
                let back: Vec<_> = of[..count].iter().map(|t| change(t, WRITTEN, ANYONE)).collect();
                for all in [false, true] {
                    say(
                        &format!("{count} of {w}x{h}{}", if all { ", with a wait for all" } else { "" }),
                        &|l, i| {
                            barrier(l, all, if i & 1 == 0 { &there } else { &back });
                            l.Dispatch(1, 1, 1)
                        },
                    );
                }
            }
        }
        let targets: Vec<ID3D12Resource> = (0..6)
            .map(|_| c.texture(1280, 720, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET))
            .collect();
        let (to, back): (Vec<_>, Vec<_>) = targets.iter().map(|t| (change(t, ANYONE, RT), change(t, RT, ANYONE))).unzip();
        say("six targets of 1280x720, there or back", &|l, i| {
            barrier(l, false, if i & 1 == 0 { &to } else { &back });
            l.Dispatch(1, 1, 1)
        });
    }
}
