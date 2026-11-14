//! `Handle`, the payload of `Value::Handle`: one counted pointer to a task, a channel, or a
//! socket, with its kind in the pointer's low bits.
//!
//! The opaque kinds share one variant of `Value` so that `Value` keeps 13 variants or
//! fewer: at 14 the compiler turns the drop of a `Value` into a jump table, and the drop of
//! a number costs 10 instructions in place of 6 (plan 089). A new opaque kind (a timer, a
//! file handle) is a new `KIND_*` value, an `unsafe impl Opaque` next to its type, and an
//! arm in `View`, `Held`, `held`, and `view`; the compiler then names every match on `View`
//! or `Held` that needs an arm.
//!
//! The pointer is what the kind's `Opaque::into_raw` gave: the data of an `Arc`, whose
//! allocation is aligned to at least 8 bytes, so its three low bits are zero and hold the
//! kind. Reading the kind needs no load, and a kind's pointer is the word less its kind,
//! which the code folds into the offsets of its loads: no pointer is added between a
//! `Value` and the data of its task, channel, or socket.

use crate::channel::Channel;
use crate::net::Socket;
use crate::value::Task;
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::ops::Deref;

/// The low bits of a handle's word that hold its kind.
const MASK: usize = 0b111;

/// A channel is kind 0, so the word of a handle of the most frequent operations (`send`,
/// `receive`) is its pointer as it is.
pub const KIND_CHANNEL: usize = 0;
pub const KIND_TASK: usize = 1;
pub const KIND_SOCKET: usize = 2;

const _: () = {
    assert!(KIND_TASK != KIND_CHANNEL && KIND_CHANNEL != KIND_SOCKET && KIND_TASK != KIND_SOCKET);
    assert!(KIND_TASK <= MASK && KIND_SOCKET <= MASK);
    assert!(<Task as Opaque>::KIND == KIND_TASK);
    assert!(<Channel as Opaque>::KIND == KIND_CHANNEL);
    assert!(<Socket as Opaque>::KIND == KIND_SOCKET);
};

/// A type a `Handle` can hold: a counted handle to an allocation that threads share.
///
/// # Safety
///
/// `into_raw` gives up the value and returns a pointer whose low three bits (`MASK`) are
/// zero; `from_raw` of that pointer gives the value back, and the handle calls it once per
/// `into_raw`, plus any number of times inside a `ManuallyDrop` that is never dropped
/// (`Ref`). `KIND` is the kind's own `KIND_*`. The type is `Send` and `Sync`.
pub unsafe trait Opaque: Sized + Send + Sync {
    const KIND: usize;
    fn into_raw(self) -> *const ();
    /// # Safety
    ///
    /// `p` came from `into_raw` of this type, as the trait's comment says.
    unsafe fn from_raw(p: *const ()) -> Self;
}

/// A task, a channel, or a socket: one word, the pointer of `Opaque::into_raw` with the
/// kind in its low bits. A clone adds a reference, and a drop gives one up, as the kind
/// does.
pub struct Handle(*const ());

// SAFETY: a handle owns one value of an `Opaque` type, and each such type is `Send` and
// `Sync` (the trait requires it); the handle reaches it only as that type.
unsafe impl Send for Handle {}
// SAFETY: as for `Send`.
unsafe impl Sync for Handle {}

/// A handle's value, given back: what `Handle::into_held` returns.
pub enum Held {
    Task(Task),
    Channel(Channel),
    Socket(Socket),
}

/// A handle's value, borrowed: what `Handle::view` returns.
pub enum View<'a> {
    Task(Ref<'a, Task>),
    Channel(Ref<'a, Channel>),
    Socket(Ref<'a, Socket>),
}

/// The value of a handle, read in place for as long as the handle is borrowed. It is
/// never dropped, so it gives up no reference.
pub struct Ref<'a, T>(ManuallyDrop<T>, PhantomData<&'a Handle>);

impl<T> Deref for Ref<'_, T> {
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &T {
        &self.0
    }
}

impl Handle {
    #[inline(always)]
    pub fn new<T: Opaque>(t: T) -> Handle {
        let p = t.into_raw();
        debug_assert!(
            p.addr() & MASK == 0,
            "an opaque value's pointer is aligned to 8"
        );
        Handle(p.map_addr(|a| a | T::KIND))
    }

    /// The handle's `KIND_*`.
    #[inline(always)]
    pub fn kind(&self) -> usize {
        self.0.addr() & MASK
    }

    #[inline(always)]
    fn raw(&self) -> *const () {
        self.0.map_addr(|a| a & !MASK)
    }

    /// The handle's value when it is of kind `T`.
    #[inline(always)]
    pub fn get<T: Opaque>(&self) -> Option<Ref<'_, T>> {
        if self.kind() != T::KIND {
            return None;
        }
        // SAFETY: the kind is `T`'s, so the pointer came from `T::into_raw`; the value is
        // in a `ManuallyDrop` that `Ref` never drops, and the handle keeps its reference
        // for the borrow's length.
        Some(Ref(
            ManuallyDrop::new(unsafe { T::from_raw(self.raw()) }),
            PhantomData,
        ))
    }

    /// The handle's value when it is of kind `T`, or the handle.
    #[inline(always)]
    pub fn take<T: Opaque>(self) -> Result<T, Handle> {
        if self.kind() != T::KIND {
            return Err(self);
        }
        let this = ManuallyDrop::new(self);
        // SAFETY: the kind is `T`'s, so the pointer came from `T::into_raw`; the handle is
        // never dropped, so this is the one `from_raw` that gives the reference back.
        Ok(unsafe { T::from_raw(this.raw()) })
    }

    /// The handle's value, by kind.
    #[inline(always)]
    pub fn into_held(self) -> Held {
        let this = ManuallyDrop::new(self);
        // SAFETY: the handle is never dropped, so this is the one `held` of its pointer.
        unsafe { this.held() }
    }

    /// The value the handle holds, given back.
    ///
    /// # Safety
    ///
    /// Called once, by the handle's last use: the handle is not used after it.
    #[inline(always)]
    unsafe fn held(&self) -> Held {
        let p = self.raw();
        // SAFETY: in each arm the kind names the type whose `into_raw` gave the pointer,
        // and the caller gives the reference up once.
        unsafe {
            match self.kind() {
                KIND_TASK => Held::Task(Task::from_raw(p)),
                KIND_CHANNEL => Held::Channel(Channel::from_raw(p)),
                KIND_SOCKET => Held::Socket(Socket::from_raw(p)),
                k => unreachable!("a handle of kind {k}"),
            }
        }
    }

    /// The handle's value, borrowed, by kind.
    #[inline(always)]
    pub fn view(&self) -> View<'_> {
        fn of<T: Opaque>(h: &Handle) -> Ref<'_, T> {
            // SAFETY: as in `get`; the caller matched the kind.
            Ref(
                ManuallyDrop::new(unsafe { T::from_raw(h.raw()) }),
                PhantomData,
            )
        }
        match self.kind() {
            KIND_TASK => View::Task(of(self)),
            KIND_CHANNEL => View::Channel(of(self)),
            KIND_SOCKET => View::Socket(of(self)),
            k => unreachable!("a handle of kind {k}"),
        }
    }

    /// The address of the handle's allocation, without its kind.
    pub fn as_ptr(&self) -> *const u8 {
        self.raw().cast()
    }

    /// The count of references to the handle's value.
    pub fn count(&self) -> usize {
        match self.view() {
            View::Task(t) => t.count(),
            View::Channel(c) => c.count(),
            View::Socket(s) => s.count(),
        }
    }
}

impl Drop for Handle {
    /// Out of line: inlined in the drop of a `Value`, it gave that drop a stack frame, which
    /// the drop of a number then set up too.
    #[inline(never)]
    fn drop(&mut self) {
        // SAFETY: `drop` is the handle's last use.
        drop(unsafe { self.held() });
    }
}

impl Clone for Handle {
    /// Out of line, as `drop` is, so that the clone of a `Value`, which is always inlined,
    /// stays as small as it was with one arm per kind.
    #[inline(never)]
    fn clone(&self) -> Handle {
        match self.view() {
            View::Task(t) => Handle::new(Task::clone(&t)),
            View::Channel(c) => Handle::new(Channel::clone(&c)),
            View::Socket(s) => Handle::new(Socket::clone(&s)),
        }
    }
}

impl PartialEq for Handle {
    /// Sockets compare as `Socket` does; tasks and channels are never equal, also not to
    /// themselves, as before they shared a variant.
    fn eq(&self, other: &Handle) -> bool {
        match (self.view(), other.view()) {
            (View::Socket(a), View::Socket(b)) => *a == *b,
            _ => false,
        }
    }
}

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.view() {
            View::Task(t) => std::fmt::Debug::fmt(&*t, f),
            View::Channel(c) => std::fmt::Debug::fmt(&*c, f),
            View::Socket(s) => std::fmt::Debug::fmt(&*s, f),
        }
    }
}

impl From<Task> for Handle {
    fn from(t: Task) -> Handle {
        Handle::new(t)
    }
}

impl From<Channel> for Handle {
    fn from(c: Channel) -> Handle {
        Handle::new(c)
    }
}

impl From<Socket> for Handle {
    fn from(s: Socket) -> Handle {
        Handle::new(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::ChannelId;
    use crate::net::{Kind, SocketId};
    use crate::tasks::TaskId;
    use crate::value::Value;

    fn task() -> Task {
        Task::done(Value::Int(7))
    }

    fn channel() -> Channel {
        Channel::new(
            ChannelId {
                maker: TaskId::default(),
                k: 1,
            },
            2,
        )
    }

    fn socket() -> Socket {
        Socket::recorded(
            SocketId {
                maker: TaskId::default(),
                k: 1,
            },
            Kind::Conn,
        )
    }

    #[test]
    fn a_handle_is_one_word_and_a_value_with_one_is_sixteen_bytes() {
        assert_eq!(size_of::<Handle>(), 8);
        assert_eq!(size_of::<Value>(), 16);
    }

    #[test]
    fn each_kind_comes_back_as_itself() {
        let h = Handle::new(task());
        assert_eq!(h.kind(), KIND_TASK);
        assert!(matches!(h.view(), View::Task(_)));
        assert!(h.get::<Channel>().is_none() && h.get::<Socket>().is_none());
        assert!(h.get::<Task>().unwrap().outcome().is_some());
        assert!(matches!(h.into_held(), Held::Task(_)));

        let h = Handle::new(channel());
        assert_eq!(h.kind(), KIND_CHANNEL);
        assert!(matches!(h.view(), View::Channel(_)));
        assert!(h.get::<Task>().is_none());
        let h = h.take::<Task>().unwrap_err();
        assert!(h.take::<Channel>().is_ok());

        let h = Handle::new(socket());
        assert_eq!(h.kind(), KIND_SOCKET);
        assert_eq!(h.get::<Socket>().unwrap().kind(), Kind::Conn);
        assert!(matches!(h.into_held(), Held::Socket(_)));
    }

    #[test]
    fn a_clone_adds_a_reference_and_a_drop_gives_it_up_for_each_kind() {
        for h in [
            Handle::new(task()),
            Handle::new(channel()),
            Handle::new(socket()),
        ] {
            assert_eq!(h.count(), 1);
            let c = h.clone();
            assert_eq!(h.count(), 2);
            assert_eq!(c.kind(), h.kind());
            assert_eq!(c.as_ptr(), h.as_ptr());
            drop(c);
            assert_eq!(h.count(), 1);
            // A view reads in place and gives nothing up.
            let _ = h.view();
            let _ = h.get::<Task>();
            assert_eq!(h.count(), 1);
        }
    }

    #[test]
    fn a_value_taken_from_its_handle_keeps_its_reference() {
        let h = Handle::new(task());
        let c = h.clone();
        let t = h.take::<Task>().unwrap();
        assert_eq!(c.count(), 2);
        drop(t);
        assert_eq!(c.count(), 1);
    }

    #[test]
    fn a_handle_moves_to_another_thread_and_is_dropped_there() {
        let hs = [
            Handle::new(task()),
            Handle::new(channel()),
            Handle::new(socket()),
        ];
        let keep = hs.to_vec();
        let counts = std::thread::spawn(move || {
            let counts: Vec<usize> = hs.iter().map(Handle::count).collect();
            drop(hs);
            counts
        })
        .join()
        .unwrap();
        assert_eq!(counts, [2, 2, 2]);
        assert!(keep.iter().all(|h| h.count() == 1));
    }

    #[test]
    fn sockets_compare_and_tasks_and_channels_do_not() {
        let s = Handle::new(socket());
        assert!(s == s.clone());
        let t = Handle::new(task());
        assert!(t != t.clone());
        let c = Handle::new(channel());
        assert!(c != c.clone());
    }
}
