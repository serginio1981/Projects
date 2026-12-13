"""Raw blobs of a case bundle: little-endian ``f32`` / ``u32`` arrays in C order, no header.

See ``contracts/specs/case-bundle.md``, section 3.
"""

from __future__ import annotations

import hashlib
from typing import Literal

import numpy as np
import numpy.typing as npt

__all__ = ["DTYPES", "BlobDtype", "blob_bytes", "sha256_hex"]

BlobDtype = Literal["f32", "u32"]

#: Contract dtype name -> numpy little-endian dtype.
DTYPES: dict[str, np.dtype[np.generic]] = {
    "f32": np.dtype("<f4"),
    "u32": np.dtype("<u4"),
}


def blob_bytes(array: npt.NDArray[np.generic], dtype: BlobDtype) -> bytes:
    """Return the exact bytes of ``array`` as a blob of ``dtype`` (C order, little-endian).

    Raises ``ValueError`` if the values do not fit the dtype exactly (integers out of the
    ``u32`` range or non-integral, non-finite floats).
    """
    target = DTYPES[dtype]
    arr = np.asarray(array)
    if dtype == "u32":
        if not np.issubdtype(arr.dtype, np.integer):
            raise ValueError("u32 blob needs an integer array")
        if arr.size and (int(arr.min()) < 0 or int(arr.max()) > 0xFFFFFFFF):
            raise ValueError("u32 blob value out of range")
    else:
        converted = arr.astype(target)
        if not np.all(np.isfinite(converted)):
            raise ValueError("f32 blob contains a non-finite value")
    return np.ascontiguousarray(arr.astype(target, copy=False)).tobytes(order="C")


def sha256_hex(data: bytes) -> str:
    """SHA-256 of ``data`` as 64 lowercase hex characters."""
    return hashlib.sha256(data).hexdigest()
