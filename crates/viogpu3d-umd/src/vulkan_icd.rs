#![allow(non_camel_case_types)]
//! Vulkan Installable Client Driver (ICD) entry points for Venus-over-VirtIO-GPU.
//!
//! Referenced by `packaging/virtio_icd.json` and registered under `VulkanDriverName` in `viogpu3d.inf`.

use core::ffi::{c_char, c_void, CStr};
use virtio_gpu_proto::gpu::capset;
use virtio_gpu_proto::pci::VIRTIO_PCI_VENDOR_ID;

use crate::transport::{escape_create_context, escape_destroy_context, D3dkmtTransport};

pub type VkResult = i32;
pub type VkInstance = *mut c_void;
pub type VkPhysicalDevice = *mut c_void;
pub type PFN_vkVoidFunction = *const c_void;

pub const VK_SUCCESS: VkResult = 0;
pub const VK_ERROR_INCOMPATIBLE_DRIVER: VkResult = -9;
pub const VK_ERROR_INITIALIZATION_FAILED: VkResult = -3;

/// Vulkan ICD Loader Magic (`ICD_LOADER_MAGIC = 0x01CDC0DE`).
const ICD_LOADER_MAGIC: usize = 0x01CD_C0DE;

#[repr(C)]
struct VenusInstance {
    loader_magic: usize,
    phys_dev: VenusPhysicalDevice,
    transport: Option<D3dkmtTransport>,
}

#[repr(C)]
struct VenusPhysicalDevice {
    loader_magic: usize,
    venus_ctx_id: u32,
    vendor_id: u32,
    device_id: u32,
    shm_bar_size: u64,
}

#[repr(C)]
pub struct VkPhysicalDevicePropertiesPartial {
    pub api_version: u32,
    pub driver_version: u32,
    pub vendor_id: u32,
    pub device_id: u32,
    pub device_type: u32,
    pub device_name: [u8; 256],
    pub pipeline_cache_uuid: [u8; 16],
}

/// Official Khronos Vulkan ICD Loader interface version negotiation.
#[no_mangle]
pub unsafe extern "system" fn vk_icdNegotiateLoaderICDInterfaceVersion(
    p_supported_version: *mut u32,
) -> VkResult {
    if p_supported_version.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let requested = *p_supported_version;
    if requested > 5 {
        *p_supported_version = 5;
    }
    VK_SUCCESS
}

/// Official Khronos Vulkan ICD instance function lookup.
#[no_mangle]
pub unsafe extern "system" fn vk_icdGetInstanceProcAddr(
    _instance: VkInstance,
    p_name: *const c_char,
) -> PFN_vkVoidFunction {
    if p_name.is_null() {
        return core::ptr::null();
    }
    let name = match CStr::from_ptr(p_name).to_str() {
        Ok(s) => s,
        Err(_) => return core::ptr::null(),
    };

    match name {
        "vkCreateInstance" => vk_create_instance as PFN_vkVoidFunction,
        "vkDestroyInstance" => vk_destroy_instance as PFN_vkVoidFunction,
        "vkEnumeratePhysicalDevices" => vk_enumerate_physical_devices as PFN_vkVoidFunction,
        "vkGetPhysicalDeviceProperties" => vk_get_physical_device_properties as PFN_vkVoidFunction,
        "vkEnumerateInstanceExtensionProperties" => {
            vk_enumerate_instance_extension_properties as PFN_vkVoidFunction
        }
        _ => core::ptr::null(),
    }
}

/// Official Khronos Vulkan ICD physical-device function lookup.
#[no_mangle]
pub unsafe extern "system" fn vk_icdGetPhysicalDeviceProcAddr(
    instance: VkInstance,
    p_name: *const c_char,
) -> PFN_vkVoidFunction {
    vk_icdGetInstanceProcAddr(instance, p_name)
}

unsafe extern "system" fn vk_enumerate_instance_extension_properties(
    _p_layer_name: *const c_char,
    p_property_count: *mut u32,
    _p_properties: *mut c_void,
) -> VkResult {
    if !p_property_count.is_null() {
        *p_property_count = 0;
    }
    VK_SUCCESS
}

unsafe extern "system" fn vk_create_instance(
    _p_create_info: *const c_void,
    _p_allocator: *const c_void,
    p_instance: *mut VkInstance,
) -> VkResult {
    if p_instance.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }

    let mut venus_ctx_id = 0u32;
    let mut shm_bar_size = 0u64;
    let mut transport = None;
    if let Some((mut tr, caps)) = D3dkmtTransport::open_first_viogpu() {
        shm_bar_size = caps.shm_bar_size;
        venus_ctx_id = escape_create_context(&mut tr, capset::VENUS, "viogpu3d-venus").unwrap_or(0);
        if venus_ctx_id != 0 {
            transport = Some(tr);
        }
    }

    let inst = Box::new(VenusInstance {
        loader_magic: ICD_LOADER_MAGIC,
        phys_dev: VenusPhysicalDevice {
            loader_magic: ICD_LOADER_MAGIC,
            venus_ctx_id,
            vendor_id: VIRTIO_PCI_VENDOR_ID as u32,
            device_id: 0x1050,
            shm_bar_size,
        },
        transport,
    });
    *p_instance = Box::into_raw(inst) as VkInstance;
    VK_SUCCESS
}

unsafe extern "system" fn vk_destroy_instance(
    instance: VkInstance,
    _p_allocator: *const c_void,
) {
    if instance.is_null() {
        return;
    }
    let mut inst = Box::from_raw(instance as *mut VenusInstance);
    if inst.phys_dev.venus_ctx_id != 0 {
        if let Some(ref mut tr) = inst.transport {
            let _ = escape_destroy_context(tr, inst.phys_dev.venus_ctx_id);
        } else if let Some((mut tr, _)) = D3dkmtTransport::open_first_viogpu() {
            let _ = escape_destroy_context(&mut tr, inst.phys_dev.venus_ctx_id);
        }
    }
}

unsafe extern "system" fn vk_enumerate_physical_devices(
    instance: VkInstance,
    p_physical_device_count: *mut u32,
    p_physical_devices: *mut VkPhysicalDevice,
) -> VkResult {
    if instance.is_null() || p_physical_device_count.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let inst = &mut *(instance as *mut VenusInstance);
    if p_physical_devices.is_null() {
        *p_physical_device_count = 1;
        return VK_SUCCESS;
    }
    if *p_physical_device_count >= 1 {
        *p_physical_devices = (&mut inst.phys_dev as *mut VenusPhysicalDevice) as VkPhysicalDevice;
        *p_physical_device_count = 1;
    }
    VK_SUCCESS
}

unsafe extern "system" fn vk_get_physical_device_properties(
    physical_device: VkPhysicalDevice,
    p_properties: *mut VkPhysicalDevicePropertiesPartial,
) {
    if physical_device.is_null() || p_properties.is_null() {
        return;
    }
    let pd = &*(physical_device as *const VenusPhysicalDevice);
    let props = &mut *p_properties;
    props.api_version = (1 << 22) | (3 << 12); // Vulkan 1.3.0
    props.driver_version = 1;
    props.vendor_id = pd.vendor_id;
    props.device_id = pd.device_id;
    props.device_type = 4; // VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU
    props.device_name = [0u8; 256];
    let name = b"VirtIO-GPU 3D (Rust/Venus)";
    props.device_name[..name.len()].copy_from_slice(name);
}
