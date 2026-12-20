//! SPIKE S2/S3 (M1 T0): a Rust thread presenting frames to a CAMetalLayer owned by a Swift view.
//! Throwaway experiment on `spike/m1-render-spikes`; never merged.
#![allow(clippy::undocumented_unsafe_blocks, clippy::cast_precision_loss, missing_debug_implementations)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CGSize;
use objc2_metal::{
    MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLCreateSystemDefaultDevice,
    MTLDevice, MTLDrawable, MTLLoadAction, MTLPixelFormat, MTLRenderPassDescriptor, MTLStoreAction,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

/// The layer, sent to the render thread. objc2 marks `CAMetalLayer` neither `Send` nor main-thread
/// only. SPIKE CLAIM TO VERIFY (S3 exit): only `nextDrawable` is called off the main thread, and
/// Apple documents it as callable from any thread; all property setters happen on main.
struct SendLayer(Retained<CAMetalLayer>);
unsafe impl Send for SendLayer {}

pub struct SpikeSurface {
    stop: Arc<AtomicBool>,
    frames: Arc<AtomicU64>,
    events: Mutex<Receiver<String>>,
    thread: Option<JoinHandle<()>>,
}

impl SpikeSurface {
    /// Called by Swift on the main thread with the view's `CAMetalLayer` pointer.
    pub fn new(layer_ptr: usize, width: u32, height: u32) -> SpikeSurface {
        let main = thread::current().name().map(str::to_owned);
        let layer: Retained<CAMetalLayer> =
            unsafe { Retained::retain(layer_ptr as *mut CAMetalLayer) }.expect("non-null layer");
        let device = MTLCreateSystemDefaultDevice().expect("Metal device");

        // Property setters on the main thread.
        layer.setDevice(Some(&device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setDrawableSize(CGSize { width: f64::from(width), height: f64::from(height) });

        let (tx, rx) = mpsc::channel();
        let _ = tx.send(format!("created on thread {main:?}, device {:?}", device.name().to_string()));

        let stop = Arc::new(AtomicBool::new(false));
        let frames = Arc::new(AtomicU64::new(0));
        let send_layer = SendLayer(layer);
        let (t_stop, t_frames) = (Arc::clone(&stop), Arc::clone(&frames));

        let thread = thread::Builder::new()
            .name("spike-render".into())
            .spawn(move || {
                let layer = send_layer;
                let queue = device.newCommandQueue().expect("command queue");
                let mut nil_drawables = 0_u64;
                while !t_stop.load(Ordering::Relaxed) {
                    autoreleasepool(|_| {
                        let Some(drawable) = layer.0.nextDrawable() else {
                            nil_drawables += 1;
                            return;
                        };
                        let n = t_frames.load(Ordering::Relaxed);
                        let pass = MTLRenderPassDescriptor::new();
                        let att = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
                        att.setTexture(Some(&drawable.texture()));
                        att.setLoadAction(MTLLoadAction::Clear);
                        att.setStoreAction(MTLStoreAction::Store);
                        let shade = (n % 120) as f64 / 120.0;
                        att.setClearColor(MTLClearColor { red: shade, green: 0.2, blue: 1.0 - shade, alpha: 1.0 });
                        let cb = queue.commandBuffer().expect("command buffer");
                        let enc = cb.renderCommandEncoderWithDescriptor(&pass).expect("encoder");
                        enc.endEncoding();
                        let as_drawable: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*drawable);
                        cb.presentDrawable(as_drawable);
                        cb.commit();
                        if n == 0 {
                            let _ = tx.send(format!(
                                "first frame presented from thread {:?}",
                                thread::current().name()
                            ));
                        }
                        t_frames.store(n + 1, Ordering::Relaxed);
                    });
                }
                let _ = tx.send(format!("render thread stopping; nil drawables: {nil_drawables}"));
            })
            .expect("spawn render thread");

        SpikeSurface { stop, frames, events: Mutex::new(rx), thread: Some(thread) }
    }

    pub fn frames_drawn(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    /// Next pending event, if any (non-blocking).
    pub fn poll_event(&self) -> Option<String> {
        self.events.lock().ok()?.try_recv().ok()
    }
}

impl Drop for SpikeSurface {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        println!(
            "spike: SpikeSurface dropped (Rust Drop ran), render thread joined after {} frames",
            self.frames.load(Ordering::Relaxed)
        );
    }
}
