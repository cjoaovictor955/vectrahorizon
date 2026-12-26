//! Unsafe utility functions for working with flatbuffers and other low-level operations.

use crate::filters::flatbuffer_generated::fb;

// Minimum alignment for the beginning of the flatbuffer data.
const MIN_ALIGNMENT: usize = 8;

/// Converts a flatbuffers Vector to a slice.
/// # Safety
/// This function uses unsafe code to convert flatbuffer vector bytes to a slice.
/// It asserts the vector data is properly aligned and sized.
#[inline(always)]
pub fn fb_vector_to_slice<T>(vector: flatbuffers::Vector<'_, T>) -> &[T] {
    let bytes = vector.bytes();

    const fn static_assert_alignment<T>() {
        // We can't use T with the size more than MIN_ALIGNMENT.
        // Since the beginning of flatbuffer data is aligned to that size,
        // the alignment of the data must be a divisor of MIN_ALIGNMENT.
        assert!(MIN_ALIGNMENT.is_multiple_of(std::mem::size_of::<T>()));
    }
    const { static_assert_alignment::<T>() };

    assert!(bytes.len().is_multiple_of(std::mem::size_of::<T>()));
    assert!((bytes.as_ptr() as usize).is_multiple_of(std::mem::align_of::<T>()));
    unsafe {
        std::slice::from_raw_parts(
            bytes.as_ptr() as *const T,
            bytes.len() / std::mem::size_of::<T>(),
        )
    }
}

// A safe wrapper around the flatbuffer data.
// It could be constructed from raw data (includes the flatbuffer verification)
// or from a builder that have just been used to construct the flatbuffer
// Invariants:
// 1. self.data() is a flatbuffer root safe to read without the verifier. It was checked in
//    `from_raw` or accepted by `Engine::deserialize` or `Engine::deserialize_owned` after
//    the same-version DAT checksum matched.
// 2. self.data() is aligned to MIN_ALIGNMENT bytes.
//    This is necessary for fb_vector_to_slice.
pub(crate) struct VerifiedFlatbufferMemory {
    // The buffer containing the flatbuffer data.
    raw_data: Vec<u8>,

    // The offset of the data in the buffer.
    // Must be aligned to MIN_ALIGNMENT bytes.
    start: usize,
}

impl VerifiedFlatbufferMemory {
    // Only for a complete DAT accepted by deserialize_dat_file with matching
    // crate version. The discarded header has room for every alignment offset.
    pub(crate) fn from_same_version_dat(mut raw_data: Vec<u8>) -> Self {
        use crate::data_format::HEADER_PREFIX_LENGTH;
        const { assert!(HEADER_PREFIX_LENGTH >= MIN_ALIGNMENT) };

        let offset = raw_data.as_ptr() as usize % MIN_ALIGNMENT;
        let start = (MIN_ALIGNMENT - offset) % MIN_ALIGNMENT;
        let len = raw_data.len() - HEADER_PREFIX_LENGTH;
        // Both operations preserve the allocation, even when the ranges overlap.
        raw_data.copy_within(HEADER_PREFIX_LENGTH.., start);
        raw_data.truncate(start + len);
        let memory = Self { raw_data, start };
        assert!((memory.data().as_ptr() as usize).is_multiple_of(MIN_ALIGNMENT));
        memory
    }

    pub(crate) fn from_raw(data: &[u8]) -> Result<Self, flatbuffers::InvalidFlatbuffer> {
        let memory = Self::from_raw_unchecked(data);

        // Verify that the data is a valid flatbuffer.
        #[cfg(test)]
        root_as_engine_calls::record();
        let _ = fb::root_as_engine(memory.data())?;

        Ok(memory)
    }

    // Creates a new VerifiedFlatbufferMemory from a builder.
    // Skip the verification, the builder must contains a valid FilterList.
    pub(crate) fn from_builder(builder: flatbuffers::FlatBufferBuilder<'_>) -> Self {
        // Keep the finished-data check. A backwards builder can otherwise
        // leave almost half its allocation unused for the entire session.
        let len = builder.finished_data().len();
        let (mut raw_data, head) = builder.collapse();
        assert_eq!(raw_data.len() - head, len);
        raw_data.copy_within(head.., 0);
        raw_data.truncate(len);
        raw_data.shrink_to_fit();
        // A Vec<u8> allocator need only provide byte alignment. Check again
        // after shrinking, when the allocation may have moved.
        if !(raw_data.as_ptr() as usize).is_multiple_of(MIN_ALIGNMENT) {
            return Self::from_raw_unchecked(&raw_data);
        }
        Self { raw_data, start: 0 }
    }

    // Aligns `data` and wraps it without running the FlatBuffer verifier.
    // The caller must already know `data` satisfies invariant 1.
    pub(crate) fn from_raw_unchecked(data: &[u8]) -> Self {
        let mut vec = Vec::with_capacity(data.len() + MIN_ALIGNMENT);
        let shift = vec.as_ptr() as usize % MIN_ALIGNMENT;

        let start = if shift == 0 {
            0
        } else {
            let shift = vec.as_ptr() as usize % MIN_ALIGNMENT;
            let padding = MIN_ALIGNMENT - shift;
            assert!(vec.capacity() >= padding);
            vec.splice(0..0, vec![0u8; padding]);
            padding
        };

        vec.extend_from_slice(data);
        assert!((vec.as_ptr() as usize + start).is_multiple_of(MIN_ALIGNMENT));

        let memory = Self {
            raw_data: vec,
            start,
        };
        assert!((memory.data().as_ptr() as usize).is_multiple_of(MIN_ALIGNMENT));
        memory
    }

    pub(crate) fn root(&self) -> fb::Engine<'_> {
        unsafe { fb::root_as_engine_unchecked(self.data()) }
    }

    pub fn data(&self) -> &[u8] {
        &self.raw_data[self.start..]
    }
}

#[cfg(test)]
pub(crate) mod root_as_engine_calls {
    use std::cell::Cell;

    thread_local! {
        static COUNT: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn record() {
        COUNT.set(COUNT.get() + 1);
    }

    pub(crate) fn count() -> usize {
        COUNT.get()
    }
}
