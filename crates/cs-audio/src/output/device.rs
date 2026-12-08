//! CPAL audio device output. This module is only built with the `device` feature.

use std::io;

use cpal::{
    BufferSize, Device, DeviceId, ErrorKind, FromSample, Host, SampleFormat, SizedSample, Stream,
    StreamConfig, SupportedBufferSize,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

use crate::mixer::SAMPLE_RATE;

use super::{
    DeviceDetail, OutputBackend, OutputCallback, OutputConfigInfo, OutputDevices, OutputFailure,
    describe_devices,
};

/// Lists the default host's output devices, marking the default one (PLAT-062). A device is named by its
/// description, with the host's driver or PCM name in brackets when that differs. With [`DeviceDetail::Configs`]
/// each device's default configuration is read too, or the error that stopped it; that opens the device, so the
/// running client asks for [`DeviceDetail::NamesOnly`], which opens none.
pub fn output_devices(detail: DeviceDetail) -> Result<OutputDevices, String> {
    let host = cpal::default_host();
    let default_id = host.default_output_device().and_then(|device| device.id().ok());
    let devices = host
        .output_devices()
        .map_err(|error| format!("cannot list the {} output devices: {error}", host.id().name()))?;
    Ok(OutputDevices {
        host: host.id().name().to_owned(),
        devices: describe_devices(
            devices,
            detail,
            device_name,
            |device| default_id.is_some() && device.id().ok() == default_id,
            |device| {
                device
                    .default_output_config()
                    .map(|config| OutputConfigInfo {
                        sample_rate: config.sample_rate(),
                        channels: config.channels(),
                        format: config.sample_format().to_string(),
                    })
                    .map_err(|error| error.to_string())
            },
        ),
    })
}

fn device_name(device: &Device) -> String {
    device.description().map_or_else(
        |_| device.to_string(),
        |description| match description.driver() {
            Some(driver) if driver != description.name() => format!("{} [{driver}]", description.name()),
            _ => description.name().to_owned(),
        },
    )
}

/// The platform's default CPAL host.
pub struct CpalBackend(Host);

impl std::fmt::Debug for CpalBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CpalBackend").field(&self.0.id()).finish()
    }
}

impl Default for CpalBackend {
    fn default() -> Self {
        Self(cpal::default_host())
    }
}

#[doc(hidden)]
pub struct CpalDevice {
    device: Device,
    id: DeviceId,
}

impl PartialEq for CpalDevice {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl std::fmt::Debug for CpalDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CpalDevice").field(&self.id).finish()
    }
}

impl OutputBackend for CpalBackend {
    type Device = CpalDevice;
    type Stream = Stream;

    fn default_device(&mut self) -> io::Result<Option<Self::Device>> {
        self.0
            .default_output_device()
            .map(|device| {
                let id = device.id().map_err(io::Error::other)?;
                Ok(CpalDevice { device, id })
            })
            .transpose()
    }

    fn open(
        &mut self,
        device: &Self::Device,
        callback: OutputCallback,
        failure: OutputFailure,
    ) -> io::Result<Self::Stream> {
        let device = &device.device;
        let preferred = device
            .default_output_config()
            .ok()
            .map(|config| config.sample_format());
        let supported = device
            .supported_output_configs()
            .map_err(io::Error::other)?
            .filter(|config| config.channels() == 2 && !config.sample_format().is_dsd())
            .filter_map(|config| config.try_with_sample_rate(SAMPLE_RATE))
            .min_by_key(|config| {
                let format = config.sample_format();
                (preferred != Some(format), format != SampleFormat::F32, format)
            })
            .ok_or_else(|| io::Error::other("default audio device has no 48 kHz stereo PCM configuration"))?;
        let mut config = supported.config();
        if let SupportedBufferSize::Range { min, max } = *supported.buffer_size()
            && min <= max
        {
            config.buffer_size = BufferSize::Fixed(512u32.clamp(min, max));
        }
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build::<f32>(device, config, callback, failure),
            SampleFormat::I16 => build::<i16>(device, config, callback, failure),
            SampleFormat::I32 => build::<i32>(device, config, callback, failure),
            SampleFormat::I24 => build::<cpal::I24>(device, config, callback, failure),
            SampleFormat::U16 => build::<u16>(device, config, callback, failure),
            SampleFormat::U8 => build::<u8>(device, config, callback, failure),
            SampleFormat::F64 => build::<f64>(device, config, callback, failure),
            SampleFormat::I8 => build::<i8>(device, config, callback, failure),
            SampleFormat::I64 => build::<i64>(device, config, callback, failure),
            SampleFormat::U24 => build::<cpal::U24>(device, config, callback, failure),
            SampleFormat::U32 => build::<u32>(device, config, callback, failure),
            SampleFormat::U64 => build::<u64>(device, config, callback, failure),
            _ => return Err(io::Error::other("unsupported native PCM sample format")),
        }
        .map_err(io::Error::other)?;
        stream.play().map_err(io::Error::other)?;
        Ok(stream)
    }
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &Device,
    config: StreamConfig,
    mut callback: OutputCallback,
    failure: OutputFailure,
) -> Result<Stream, cpal::Error> {
    device.build_output_stream(
        config,
        move |output, _| callback.write(output, T::from_sample),
        move |error| {
            if !matches!(error.kind(), ErrorKind::Xrun | ErrorKind::RealtimeDenied) {
                failure.report();
            }
        },
        None,
    )
}
