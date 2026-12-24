//! The GPU filter's entry point: `premiere::define_gpu_filter!` as it is, and `upcoming::instance_created` when the host makes
//! an instance, which it does before it renders with it (when a project opens, for the clip under the playhead)

use premiere::{ self as pr, GpuFilter };
use super::{ premiere::PremiereGPU, upcoming };

unsafe extern "C" fn gpu_filter_create_instance(instance_data: *mut pr::sys::PrGPUFilterInstance) -> pr::sys::prSuiteError {
    assert!(!instance_data.is_null());

    let util_funcs = (*(*(*instance_data).piSuites).utilFuncs);
    let sp_basic_suite = (util_funcs.getSPBasicSuite.unwrap())();

    let _pica = pr::PicaBasicSuite::from_sp_basic_suite_raw(sp_basic_suite);

    let result = (|| -> Result<Box<pr::GpuFilterInstance<PremiereGPU>>, pr::Error> {
        let gpu_suite = pr::suites::GPUDevice::new()?;
        let gpu_info = gpu_suite.device_info((*instance_data).inDeviceIndex)?;
        Ok(Box::new(pr::GpuFilterInstance {
            data: pr::GpuFilterData {
                instance_ptr: instance_data,
                gpu_device_suite:           gpu_suite,
                gpu_image_processing_suite: pr::suites::GPUImageProcessing::new()?,
                memory_manager_suite:       pr::suites::MemoryManager::new()?,
                ppix_suite:                 pr::suites::PPix::new()?,
                ppix2_suite:                pr::suites::PPix2::new()?,
                video_segment_suite:        pr::suites::VideoSegment::new()?,
                gpu_info
            },
            instance: <PremiereGPU>::default(),
        }))
    })();

    match result {
        Ok(instance) => {
            upcoming::instance_created(&instance.data);
            (*instance_data).ioPrivatePluginData = Box::into_raw(instance) as *mut _;
            pr::sys::suiteError_NoError
        }
        Err(e) => {
            e as pr::sys::prSuiteError
        }
    }
}

unsafe extern "C" fn gpu_filter_dispose_instance(instance_data: *mut pr::sys::PrGPUFilterInstance) -> pr::sys::prSuiteError {
    let util_funcs = (*(*(*instance_data).piSuites).utilFuncs);
    let _pica = pr::PicaBasicSuite::from_sp_basic_suite_raw((util_funcs.getSPBasicSuite.unwrap())());

    let _ = Box::<pr::GpuFilterInstance<PremiereGPU>>::from_raw((*instance_data).ioPrivatePluginData as *mut _);

    (*instance_data).ioPrivatePluginData = std::ptr::null_mut();

    pr::sys::suiteError_NoError
}

unsafe extern "C" fn gpu_filter_get_frame_dependencies(
    instance_data: *mut pr::sys::PrGPUFilterInstance,
    render_params: *const pr::sys::PrGPUFilterRenderParams,
    io_query_index: *mut pr::sys::csSDK_int32,
    out_frame_dependencies: *mut pr::sys::PrGPUFilterFrameDependency,
) -> pr::sys::prSuiteError {
    let util_funcs = (*(*(*instance_data).piSuites).utilFuncs);
    let _pica = pr::PicaBasicSuite::from_sp_basic_suite_raw((util_funcs.getSPBasicSuite.unwrap())());

    let mut instance = Box::<pr::GpuFilterInstance<PremiereGPU>>::from_raw((*instance_data).ioPrivatePluginData as *mut _);

    instance.data.instance_ptr = instance_data;

    let render_params = pr::RenderParams::from_raw(render_params);
    let result = instance.instance.get_frame_dependencies(&instance.data, render_params, &mut *io_query_index);

    let _ = Box::into_raw(instance); // leak the box so it doesn't run the destructor

    match result {
        Ok(dep) => {
            *out_frame_dependencies = dep;
            pr::sys::suiteError_NoError
        },
        Err(e) => e as pr::sys::prSuiteError,
    }
}

unsafe extern "C" fn gpu_filter_precompute(
    instance_data: *mut pr::sys::PrGPUFilterInstance,
    render_params: *const pr::sys::PrGPUFilterRenderParams,
    index: pr::sys::csSDK_int32,
    frame: pr::sys::PPixHand,
) -> pr::sys::prSuiteError {
    let util_funcs = (*(*(*instance_data).piSuites).utilFuncs);
    let _pica = pr::PicaBasicSuite::from_sp_basic_suite_raw((util_funcs.getSPBasicSuite.unwrap())());

    let mut instance = Box::<pr::GpuFilterInstance<PremiereGPU>>::from_raw((*instance_data).ioPrivatePluginData as *mut _);

    instance.data.instance_ptr = instance_data;

    let render_params = pr::RenderParams::from_raw(render_params);
    let result = instance.instance.precompute(&instance.data, render_params, index, frame);

    let _ = Box::into_raw(instance); // leak the box so it doesn't run the destructor

    match result {
        Ok(_) => pr::sys::suiteError_NoError,
        Err(e) => e as pr::sys::prSuiteError,
    }
}

unsafe extern "C" fn gpu_filter_render(
    instance_data: *mut pr::sys::PrGPUFilterInstance,
    render_params: *const pr::sys::PrGPUFilterRenderParams,
    frames: *const pr::sys::PPixHand,
    frame_count: pr::sys::csSDK_size_t,
    out_frame: *mut pr::sys::PPixHand,
) -> pr::sys::prSuiteError {
    let util_funcs = (*(*(*instance_data).piSuites).utilFuncs);
    let _pica = pr::PicaBasicSuite::from_sp_basic_suite_raw((util_funcs.getSPBasicSuite.unwrap())());

    let mut instance = Box::<pr::GpuFilterInstance<PremiereGPU>>::from_raw((*instance_data).ioPrivatePluginData as *mut _);

    instance.data.instance_ptr = instance_data;

    let render_params = pr::RenderParams::from_raw(render_params);
    let result = instance.instance.render(&instance.data, render_params, frames, frame_count as usize, out_frame);

    let _ = Box::into_raw(instance); // leak the box so it doesn't run the destructor

    match result {
        Ok(_) => pr::sys::suiteError_NoError,
        Err(e) => e as pr::sys::prSuiteError,
    }
}

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub unsafe extern "C" fn xGPUFilterEntry(
    host_interface_version: pr::sys::csSDK_uint32,
    io_index: *mut pr::sys::csSDK_int32,
    is_startup: pr::sys::prBool,
    pi_suites: pr::sys::piSuitesPtr,
    out_filter: *mut pr::sys::PrGPUFilter,
    out_filter_info: *mut pr::sys::PrGPUFilterInfo,
) -> pr::sys::prSuiteError {

    let util_funcs = (*(*pi_suites).utilFuncs);
    let _pica = pr::PicaBasicSuite::from_sp_basic_suite_raw((util_funcs.getSPBasicSuite.unwrap())());

    if is_startup == 1 {
        (*out_filter).CreateInstance       = Some(gpu_filter_create_instance);
        (*out_filter).DisposeInstance      = Some(gpu_filter_dispose_instance);
        (*out_filter).GetFrameDependencies = Some(gpu_filter_get_frame_dependencies);
        (*out_filter).Precompute           = Some(gpu_filter_precompute);
        (*out_filter).Render               = Some(gpu_filter_render);

        let plugin_count = 1;

        let index = *io_index;
        if index + 1 > plugin_count {
            return pr::sys::suiteError_InvalidParms;
        }
        if index + 1 < plugin_count {
            *io_index += 1;
        }

        // let match_name = pr::sys::PrSDKString::default();
        (*out_filter_info).outMatchName = unsafe { std::mem::zeroed() };
        (*out_filter_info).outInterfaceVersion = pr::sys::PrSDKGPUFilterInterfaceVersion;

        <PremiereGPU>::global_init();
    } else {
        <PremiereGPU>::global_destroy();
    }

    pr::sys::suiteError_NoError
}
