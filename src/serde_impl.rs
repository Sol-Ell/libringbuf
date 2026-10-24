//! `serde` sequence support for [`RingBuf<T>`](crate::RingBuf).

use core::fmt;
use core::marker::PhantomData;

use serde::de::{self, Deserialize, Deserializer, SeqAccess, Visitor};
use serde::ser::{Serialize, SerializeSeq, Serializer};

use crate::RingBuf;

/// The largest sequence size hint used for a best-effort reservation.
const MAX_HINT_RESERVE: usize = 4096;

impl<T: Serialize> Serialize for RingBuf<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut seq = serializer.serialize_seq(Some(self.len()))?;
        for element in self.iter() {
            seq.serialize_element(element)?;
        }
        seq.end()
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for RingBuf<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_seq(RingBufVisitor(PhantomData))
    }
}

struct RingBufVisitor<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for RingBufVisitor<T> {
    type Value = RingBuf<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a sequence")
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let hint = seq.size_hint().unwrap_or(0).min(MAX_HINT_RESERVE);
        let mut ring = RingBuf::new();
        if hint != 0 {
            // The sequence length is attacker-controlled. Reserving is only a
            // best effort; on failure the pushes below grow by doubling.
            let _ = ring.try_reserve(hint);
        }
        while let Some(value) = seq.next_element()? {
            // Reserve explicitly so the concrete `TryReserveError`, not just
            // the rejected value, reaches the deserializer's error type.
            if let Err(err) = ring.try_reserve(1) {
                return Err(de::Error::custom(err));
            }
            // The reservation above guarantees capacity. Keep the fallible
            // insert so that a broken invariant reports an error instead of
            // panicking.
            ring.try_push_back(value)
                .map_err(|_| de::Error::custom("ring buffer failed to grow"))?;
        }
        Ok(ring)
    }
}
