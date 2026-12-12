// Size-segregated 5-pool D3D12 Memory Allocator shim for `larp_gpu::texheap`.
// Tuned for low external VRAM fragmentation on 8 GB GPUs (RX 6650 XT).
#include "D3D12MemAlloc.h"

#include <new>

template <class Body>
static HRESULT guarded(Body&& body) noexcept {
    try {
        return body();
    } catch (const std::bad_alloc&) {
        return E_OUTOFMEMORY;
    } catch (...) {
        return E_FAIL;
    }
}

// {5C2E8E1B-93F4-4B0C-A6D1-3E7F0B2A9C44}
static const GUID PIECE = { 0x5c2e8e1b, 0x93f4, 0x4b0c, { 0xa6, 0xd1, 0x3e, 0x7f, 0x0b, 0x2a, 0x9c, 0x44 } };

struct Heaps {
    D3D12MA::Allocator* allocator;
    // Size-segregated pools to bound external fragmentation:
    // [0] medium non-RT (<= 1 MiB, 64 KiB aligned)  -> block / 2 (16 MiB on 8 GB)
    // [1] RT / DS targets                           -> block     (32 MiB on 8 GB)
    // [2] tiny 4 KiB-aligned non-RT (<= 128 KiB)    -> block / 4 ( 8 MiB on 8 GB)
    // [3] large non-RT (1 MiB < size <= 4 MiB)      -> block / 2 (16 MiB on 8 GB)
    // [4] xlarge non-RT (> 4 MiB)                   -> block     (32 MiB on 8 GB)
    D3D12MA::Pool* pools[5];
    UINT64 block;
};

static const UINT64 SMALL_MOST  = 128ULL << 10; // 128 KiB
static const UINT64 MEDIUM_MOST =   1ULL << 20; //   1 MiB
static const UINT64 LARGE_MOST  =   4ULL << 20; //   4 MiB

static D3D12_HEAP_FLAGS holds(int target) {
    return target ? D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES : D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES;
}

static int pool_for(int target, bool on_small, UINT64 size) {
    if (target) return 1;
    if (on_small) return 2;
    if (size <= MEDIUM_MOST) return 0;
    if (size <= LARGE_MOST) return 3;
    return 4;
}

static UINT64 block_for_pool(UINT64 block, int pool) {
    const UINT64 tiny_block = block >= (16ULL << 20) ? (block / 4) : block;
    const UINT64 med_block  = block >= (16ULL << 20) ? (block / 2) : block;
    const UINT64 sizes[5] = { med_block, block, tiny_block, med_block, block };
    return sizes[pool];
}

extern "C" HRESULT larp_d3d12ma_create(ID3D12Device* device, IDXGIAdapter* adapter, UINT64 block, Heaps** heaps) {
    return guarded([&]() -> HRESULT {
        *heaps = nullptr;
        D3D12MA::ALLOCATOR_DESC desc = {};
        desc.pDevice = device;
        desc.pAdapter = adapter;
        desc.Flags = D3D12MA::ALLOCATOR_FLAG_DEFAULT_POOLS_NOT_ZEROED;
        Heaps made = {};
        made.block = block;
        HRESULT hr = D3D12MA::CreateAllocator(&desc, &made.allocator);
        for (int i = 0; SUCCEEDED(hr) && i < 5; ++i) {
            D3D12MA::POOL_DESC pool = {};
            pool.HeapProperties.Type = D3D12_HEAP_TYPE_DEFAULT;
            pool.HeapFlags = holds(i == 1) | D3D12MA_RECOMMENDED_HEAP_FLAGS;
            pool.BlockSize = block_for_pool(block, i);
            hr = made.allocator->CreatePool(&pool, &made.pools[i]);
        }
        if (FAILED(hr)) {
            for (D3D12MA::Pool* pool : made.pools)
                if (pool) pool->Release();
            if (made.allocator) made.allocator->Release();
            return hr;
        }
        *heaps = new Heaps(made);
        return S_OK;
    });
}

static D3D12_RESOURCE_ALLOCATION_INFO allocation_info(ID3D12Device* device, const D3D12_RESOURCE_DESC* desc) {
#if defined(_MSC_VER) || !defined(_WIN32)
    return device->GetResourceAllocationInfo(0, 1, desc);
#else
    D3D12_RESOURCE_ALLOCATION_INFO info;
    return *device->GetResourceAllocationInfo(&info, 0, 1, desc);
#endif
}

static bool on_4k(ID3D12Device* device, D3D12_RESOURCE_DESC* desc, D3D12_RESOURCE_ALLOCATION_INFO* whole) {
    if (whole->SizeInBytes > SMALL_MOST || desc->Alignment != 0 || desc->SampleDesc.Count != 1 ||
        desc->Layout != D3D12_TEXTURE_LAYOUT_UNKNOWN || desc->Dimension == D3D12_RESOURCE_DIMENSION_BUFFER ||
        (desc->Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)))
        return false;
    desc->Alignment = D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT;
    const D3D12_RESOURCE_ALLOCATION_INFO on = allocation_info(device, desc);
    if (on.SizeInBytes != UINT64_MAX && on.Alignment == D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT &&
        on.SizeInBytes < whole->SizeInBytes) {
        *whole = on;
        return true;
    }
    desc->Alignment = 0;
    return false;
}

static HRESULT place(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* desc,
                     const D3D12_RESOURCE_ALLOCATION_INFO* info, bool on_small, D3D12_RESOURCE_STATES state, BOOL grow,
                     ID3D12Resource** texture, UINT32* how) {
    *texture = nullptr;
    *how = 0;
    const int target = (desc->Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)) != 0;
    D3D12MA::Allocation* piece = nullptr;
    HRESULT hr;
    if (info->SizeInBytes > heaps->block) {
        D3D12MA::ALLOCATION_DESC own = {};
        own.HeapType = D3D12_HEAP_TYPE_DEFAULT;
        own.ExtraHeapFlags = holds(target);
        own.Flags = D3D12MA::ALLOCATION_FLAG_COMMITTED;
        hr = heaps->allocator->AllocateMemory(&own, info, &piece);
        *how = 2;
    } else {
        const int pool_idx = pool_for(target, on_small, info->SizeInBytes);
        D3D12MA::ALLOCATION_DESC in = {};
        in.CustomPool = heaps->pools[pool_idx];
        in.Flags = grow ? D3D12MA::ALLOCATION_FLAG_NONE : D3D12MA::ALLOCATION_FLAG_NEVER_ALLOCATE;
        hr = heaps->allocator->AllocateMemory(&in, info, &piece);
        if (FAILED(hr) && !grow) {
            in.Flags = D3D12MA::ALLOCATION_FLAG_NONE;
            hr = heaps->allocator->AllocateMemory(&in, info, &piece);
            *how = 1;
        }
    }
    if (FAILED(hr)) return hr;
    hr = device->CreatePlacedResource(piece->GetHeap(), piece->GetOffset(), desc, state, nullptr, IID_PPV_ARGS(texture));
    if (SUCCEEDED(hr)) hr = (*texture)->SetPrivateDataInterface(PIECE, piece);
    piece->Release();
    if (FAILED(hr) && *texture) {
        (*texture)->Release();
        *texture = nullptr;
    }
    return hr;
}

extern "C" HRESULT larp_d3d12ma_texture(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* asked,
                                           D3D12_RESOURCE_STATES state, BOOL grow, ID3D12Resource** texture,
                                           UINT64* bytes, UINT32* how, UINT64* saved) {
    return guarded([&]() -> HRESULT {
        *texture = nullptr;
        *how = 0;
        *saved = 0;
        D3D12_RESOURCE_DESC desc = *asked;
        const D3D12_RESOURCE_ALLOCATION_INFO whole = allocation_info(device, &desc);
        if (whole.SizeInBytes == UINT64_MAX) return E_INVALIDARG;
        D3D12_RESOURCE_ALLOCATION_INFO info = whole;
        if (on_4k(device, &desc, &info)) {
            *bytes = info.SizeInBytes;
            if (SUCCEEDED(place(heaps, device, &desc, &info, true, state, grow, texture, how))) {
                *how += 4;
                *saved = whole.SizeInBytes - info.SizeInBytes;
                return S_OK;
            }
            desc.Alignment = 0;
        }
        *bytes = whole.SizeInBytes;
        return place(heaps, device, &desc, &whole, false, state, grow, texture, how);
    });
}

extern "C" void larp_d3d12ma_bytes(Heaps* heaps, UINT64* all, UINT64* taken) {
    D3D12MA::Budget own = {};
    heaps->allocator->GetBudget(&own, nullptr);
    *all = own.Stats.BlockBytes;
    *taken = own.Stats.AllocationBytes;
}

extern "C" void larp_d3d12ma_blocks(Heaps* heaps, UINT64* count, UINT64* bytes) {
    *count = 0;
    *bytes = 0;
    for (D3D12MA::Pool* pool : heaps->pools) {
        D3D12MA::Statistics s = {};
        pool->GetStatistics(&s);
        *count += s.BlockCount;
        *bytes += s.BlockBytes;
    }
}
