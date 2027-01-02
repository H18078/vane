// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Guest memory and address spaces: the arena of frames, vane's page table,
//! VMAs, and the ELF loader.

pub mod arena;
pub mod elf;
pub mod space;
