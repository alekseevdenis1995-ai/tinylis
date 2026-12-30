//! Микрофон через Audio Queue: она сама приводит звук к 16 кГц, моно, f32.

use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};
use std::sync::Mutex;

use objc2_audio_toolbox::*;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_core_audio::*;
use objc2_core_audio_types::*;
use objc2_core_foundation::{CFRetained, CFString};

use super::Result;

/// Отсчётов в одном буфере: 20 мс.
const FRAMES: u32 = tinyasr::SAMPLE_RATE / 50;

pub fn access() -> Option<&'static str> {
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(AVMediaTypeAudio.unwrap()) };
    match status {
        AVAuthorizationStatus::Authorized => None,
        AVAuthorizationStatus::NotDetermined => Some("requestMic"),
        _ => Some("microphone"),
    }
}

pub fn request() {
    let done = block2::RcBlock::new(|_: objc2::runtime::Bool| {});
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(AVMediaTypeAudio.unwrap(), &done) };
}

fn check(status: i32, what: &str) -> Result<()> {
    if status == 0 { Ok(()) } else { Err(format!("{what}: {status}")) }
}

/// Свойство звукового устройства целиком, как байты нужного типа.
fn property<T: Clone>(object: AudioObjectID, what: u32, scope: u32, empty: T) -> Option<Vec<T>> {
    let mut address = AudioObjectPropertyAddress { mSelector: what, mScope: scope, mElement: kAudioObjectPropertyElementMain };
    let address = NonNull::from(&mut address);
    let mut size = 0u32;
    unsafe {
        check(AudioObjectGetPropertyDataSize(object, address, 0, null(), NonNull::from(&mut size)), "size").ok()?;
        let mut all = vec![empty; size as usize / size_of::<T>()];
        let to = NonNull::new(all.as_mut_ptr())?.cast();
        check(AudioObjectGetPropertyData(object, address, 0, null(), NonNull::from(&mut size), to), "data").ok()?;
        all.truncate(size as usize / size_of::<T>());
        Some(all)
    }
}

fn text(object: AudioObjectID, what: u32) -> Option<String> {
    let found = property::<*mut CFString>(object, what, kAudioObjectPropertyScopeGlobal, null_mut())?;
    Some(unsafe { CFRetained::from_raw(NonNull::new(*found.first()?)?) }.to_string())
}

/// Подключённые микрофоны: идентификатор и название.
pub fn mics() -> Vec<(String, String)> {
    let all = property::<AudioObjectID>(kAudioObjectSystemObject as u32, kAudioHardwarePropertyDevices, kAudioObjectPropertyScopeGlobal, 0);
    all.unwrap_or_default()
        .into_iter()
        .filter(|&d| property::<u32>(d, kAudioDevicePropertyStreams, kAudioObjectPropertyScopeInput, 0).is_some_and(|s| !s.is_empty()))
        .filter_map(|d| Some((text(d, kAudioDevicePropertyDeviceUID)?, text(d, kAudioObjectPropertyName)?)))
        .collect()
}

pub struct Mic {
    queue: AudioQueueRef,
    /// Сюда складывает звук системный поток. Адрес не должен меняться, поэтому Box.
    heard: Box<Mutex<Vec<f32>>>,
}

impl Mic {
    /// Выбранный микрофон, а если его отключили или не выбирали - тот, что выбран в macOS.
    pub fn open(id: &str) -> Result<Mic> {
        if access().is_some() {
            return Err("нет доступа к микрофону".into());
        }
        if mics().is_empty() {
            return Err("микрофонов нет".into());
        }
        if id.is_empty() { Mic::start("") } else { Mic::start(id).or_else(|_| Mic::start("")) }
    }

    fn start(id: &str) -> Result<Mic> {
        let mut format = AudioStreamBasicDescription {
            mSampleRate: tinyasr::SAMPLE_RATE as f64,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
            mBytesPerPacket: 4,
            mFramesPerPacket: 1,
            mBytesPerFrame: 4,
            mChannelsPerFrame: 1,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        let heard = Box::new(Mutex::new(Vec::new()));
        let mut queue = null_mut();
        unsafe {
            let to = (&*heard as *const Mutex<Vec<f32>>).cast_mut().cast();
            check(AudioQueueNewInput(NonNull::from(&mut format), Some(on_sound), to, None, None, 0, NonNull::from(&mut queue)), "AudioQueueNewInput")?;
            let mic = Mic { queue, heard }; // с этого места очередь закроется и при ошибке
            if !id.is_empty() {
                let uid = CFString::from_str(id);
                let mut uid: *const CFString = &*uid;
                check(AudioQueueSetProperty(queue, kAudioQueueProperty_CurrentDevice, NonNull::from(&mut uid).cast(), size_of::<*const CFString>() as u32), "CurrentDevice")?;
            }
            for _ in 0..8 {
                let mut buffer = null_mut();
                check(AudioQueueAllocateBuffer(queue, FRAMES * 4, NonNull::from(&mut buffer)), "AudioQueueAllocateBuffer")?;
                check(AudioQueueEnqueueBuffer(queue, buffer, 0, null()), "AudioQueueEnqueueBuffer")?;
            }
            check(AudioQueueStart(queue, null()), "AudioQueueStart")?;
            Ok(mic)
        }
    }

    /// Дописывает в `pcm` всё, что накопилось.
    pub fn read(&self, pcm: &mut Vec<f32>) -> Result<()> {
        pcm.append(&mut self.heard.lock().unwrap());
        Ok(())
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        // true - сразу: после возврата система к `heard` уже не обращается
        unsafe { AudioQueueDispose(self.queue, true) };
    }
}

unsafe extern "C-unwind" fn on_sound(
    to: *mut c_void,
    queue: AudioQueueRef,
    buffer: AudioQueueBufferRef,
    _: NonNull<AudioTimeStamp>,
    _: u32,
    _: *const AudioStreamPacketDescription,
) {
    unsafe {
        let heard = &*(to as *const Mutex<Vec<f32>>);
        let sound = std::slice::from_raw_parts((*buffer).mAudioData.as_ptr() as *const f32, (*buffer).mAudioDataByteSize as usize / 4);
        heard.lock().unwrap().extend_from_slice(sound);
        AudioQueueEnqueueBuffer(queue, buffer, 0, null());
    }
}
