#ifndef _CXL_ARROW_ZC_IPC_H_
#define _CXL_ARROW_ZC_IPC_H_

#include <cstdint>
#include <cstdio>
#include <memory>
#include <vector>

#include <shm-cxl.hpp>

#include <arrow/api.h>
#include <arrow/io/memory.h>
#include <arrow/ipc/api.h>
#include <arrow/result.h>
#include <arrow/util/logging.h>

#include "log.hpp"

namespace cxl_arrow_batch {

constexpr uint64_t NULL_BUF = UINT64_MAX;
constexpr uint64_t EMPTY_BUF = UINT64_MAX - 1;

constexpr uint64_t MAGIC = 0x56019;
constexpr uint64_t MAGIC_IDX = 0;
constexpr uint64_t CXL_OFFSETS_LEN_IDX = 1;

constexpr uint64_t CXL_NUM_ROWS_IDX = 8;
constexpr uint64_t CXL_SCHEMA_PTR_IDX = 9;
constexpr uint64_t CXL_SCHEMA_LEN_IDX = 10;
constexpr uint64_t CXL_BUF_OFFSETS_NUM_IDX = 11;
constexpr uint64_t CXL_BUF_OFFSETS_START_IDX = 12;

inline void encode(const arrow::ArrayData &d, CXLSharedSegment *seg,
                   std::vector<uint64_t> &w) {
  w.push_back(d.length);
  w.push_back(d.null_count.load());
  w.push_back(d.offset);
  w.push_back(d.buffers.size());
  for (const auto &b : d.buffers) {
    if (b) {
      if (b->size() == 0) {
        w.push_back(EMPTY_BUF);
        w.push_back(0);
        continue;
      }
      auto buffer_data_ptr = const_cast<uint8_t *>(b->data());
      w.push_back(
          seg->to_offset(reinterpret_cast<Cacheline *>(buffer_data_ptr)));
      w.push_back(static_cast<uint64_t>(b->size()));

      POC_LOG(DEBUG, "encode() -> buffer at %p (size: %zu b)\n",
              buffer_data_ptr, b->size());
      range_flush(buffer_data_ptr, b->size());
    } else {
      w.push_back(NULL_BUF);
      w.push_back(0);
    }
  }
  w.push_back(d.child_data.size());
  for (const auto &c : d.child_data) {
    encode(*c, seg, w);
  }
  w.push_back(d.dictionary ? 1 : 0);
  if (d.dictionary) {
    encode(*d.dictionary, seg, w);
  }
}

struct Decoder {
  const uint64_t *p;
  const uint64_t *end;
  CXLSharedSegment *seg;

  uint64_t take() {
    ARROW_CHECK_LT(p, end);
    return *p++;
  }

  std::shared_ptr<arrow::Buffer> to_cxl_buffer(Cacheline *ptr, int64_t size) {
    range_invalidate(ptr, size);
    return arrow::Buffer::Wrap(reinterpret_cast<uint8_t *>(ptr), size);
  }

  std::shared_ptr<arrow::ArrayData> node() {
    auto d = std::make_shared<arrow::ArrayData>();
    d->length = static_cast<int64_t>(take());
    d->null_count = static_cast<int64_t>(take());
    d->offset = static_cast<int64_t>(take());

    size_t nbuf = take();
    d->buffers.resize(nbuf);
    for (size_t i = 0; i < nbuf; ++i) {
      uint64_t off = take();
      int64_t size = static_cast<int64_t>(take());
      d->buffers[i] = (off == NULL_BUF) ? nullptr
                      : (off == EMPTY_BUF)
                          ? std::make_shared<arrow::Buffer>(nullptr, 0)
                          : to_cxl_buffer(seg->to_ptr(off), size);
    }

    size_t nchild = take();
    d->child_data.resize(nchild);
    for (size_t i = 0; i < nchild; ++i)
      d->child_data[i] = node();

    d->dictionary = take() ? node() : nullptr;
    return d;
  }
};

inline arrow::Status set_types(arrow::ArrayData &d,
                               const std::shared_ptr<arrow::DataType> &t) {
  d.type = t;
  const arrow::DataType *st = t.get();
  while (st->id() == arrow::Type::EXTENSION) {
    st = static_cast<const arrow::ExtensionType *>(st)->storage_type().get();
  }
  if (st->id() == arrow::Type::DICTIONARY) {
    if (!d.dictionary)
      return arrow::Status::Invalid("dictionary type without dictionary data");
    ARROW_RETURN_NOT_OK(set_types(
        *d.dictionary,
        static_cast<const arrow::DictionaryType *>(st)->value_type()));
    return arrow::Status::OK();
  }
  if (d.dictionary ||
      static_cast<int>(d.child_data.size()) != st->num_fields()) {
    return arrow::Status::Invalid("descriptor does not match type ",
                                  t->ToString());
  }
  for (int i = 0; i < st->num_fields(); ++i) {
    ARROW_RETURN_NOT_OK(set_types(*d.child_data[i], st->field(i)->type()));
  }
  return arrow::Status::OK();
}

/// -------
/// API
/// -------

// Collect all buffer pointers contained in the given record batch,
// allocate them on the CXL segment and return the offset to that location.
inline SegmentOffset share(std::shared_ptr<arrow::RecordBatch> batch,
                           CXLSharedSegment *seg, arrow::MemoryPool *cxl_pool) {
  // We use the arrow IPC traversal to get the schema
  auto schema_buf =
      arrow::ipc::SerializeSchema(*batch->schema(), cxl_pool).ValueOrDie();
  // TODO this gets dropped to early...
  // Would be fixed if the actual schema buffer is directly allocated on CXL
  // like the column buffers.

  // Collect all buffer
  std::vector<uint64_t> bufferOffsets;
  for (int i = 0; i < batch->num_columns(); ++i) {
    encode(*batch->column_data(i), seg, bufferOffsets);
  }

  auto schema_addr = schema_buf->data();

  // Allocate CXL memory to place offsets
  // Size:
  // CL0 Header: Magic + Length
  // CLn : SchemaPtr + SchemaLen + NumRows + bufferOffsetsLen + 1 * bufferoffset
  const auto required_bytes = (8 + 4 + bufferOffsets.size()) * sizeof(uint64_t);
  const auto cxl_mem_block = seg->cl_alloc(required_bytes);

  POC_LOG(DEBUG, "share() -> offsets at vaddr %p (offset = %zu)\n",
          cxl_mem_block, seg->to_offset(cxl_mem_block));
  uint64_t *dst = reinterpret_cast<uint64_t *>(cxl_mem_block);
  // Header cacheline
  dst[MAGIC_IDX] = MAGIC;
  dst[CXL_OFFSETS_LEN_IDX] =
      required_bytes - 64; // Size of the part after the header

  // Next cacheline
  // Schema pointer and size
  dst[CXL_SCHEMA_LEN_IDX] = schema_buf->size();
  dst[CXL_SCHEMA_PTR_IDX] = seg->to_offset(
      reinterpret_cast<Cacheline *>(const_cast<uint8_t *>(schema_addr)));
  range_flush(reinterpret_cast<Cacheline *>(const_cast<uint8_t *>(schema_addr)),
              schema_buf->size());

  // Data buffers
  dst[CXL_NUM_ROWS_IDX] = batch->num_rows();
  dst[CXL_BUF_OFFSETS_NUM_IDX] = bufferOffsets.size();
  for (size_t i = 0; i < bufferOffsets.size(); ++i) {
    dst[CXL_BUF_OFFSETS_START_IDX + i] = bufferOffsets[i];
    // Already flushed during encode
  }

  // Flush all cachelines and fence to await completion
  range_flush_sync(dst, required_bytes);

  // Return the offset to the CXL offsets structure
  return seg->to_offset(cxl_mem_block);
}

// Reconstruct a RecordBatch from a given CXL segment offset.
// The location is expected to contain a list of sizes and offsets
// required to reconstruct schema and buffer pointer for the original record
// batch.
inline arrow::Result<std::shared_ptr<arrow::RecordBatch>>
from_shared(SegmentOffset offset, CXLSharedSegment *seg) {
  const auto *block = reinterpret_cast<const uint64_t *>(seg->to_ptr(offset));
  POC_LOG(DEBUG, "from_shared() -> offsets at vaddr %p (offset = %zu)\n", block,
          offset);

  // invalidate the first cacheline which contains the actual information
  range_invalidate_sync(reinterpret_cast<void *>(const_cast<uint64_t *>(block)),
                        64);
  if (block[MAGIC_IDX] != MAGIC) {
    return arrow::Status::Invalid("bad magic");
  }
  // invalidate the actual metadata cachelines
  range_invalidate_sync(
      reinterpret_cast<void *>(const_cast<uint64_t *>(block + 8)),
      block[CXL_OFFSETS_LEN_IDX]);

  // Reconstruct schema
  const uint64_t schema_len = block[CXL_SCHEMA_LEN_IDX];
  auto schema_ptr =
      reinterpret_cast<void *>(seg->to_ptr(block[CXL_SCHEMA_PTR_IDX]));
  range_invalidate_sync(schema_ptr, schema_len);

  arrow::io::BufferReader in(std::make_shared<arrow::Buffer>(
      reinterpret_cast<uint8_t *>(schema_ptr), schema_len));
  arrow::ipc::DictionaryMemo memo;
  ARROW_ASSIGN_OR_RAISE(auto schema, arrow::ipc::ReadSchema(&in, &memo));

  // Reconstrucr buffers
  const int64_t num_rows = static_cast<int64_t>(block[CXL_NUM_ROWS_IDX]);
  const uint64_t n_words = block[CXL_BUF_OFFSETS_NUM_IDX];
  const uint64_t *words = block + CXL_BUF_OFFSETS_START_IDX;
  Decoder dec{words, words + n_words, seg};
  std::vector<std::shared_ptr<arrow::Array>> cols(schema->num_fields());
  for (int i = 0; i < schema->num_fields(); ++i) {
    auto data = dec.node();
    ARROW_RETURN_NOT_OK(set_types(*data, schema->field(i)->type()));
    cols[i] = arrow::MakeArray(data);
  }
  return arrow::RecordBatch::Make(std::move(schema), num_rows, std::move(cols));
}

} // namespace cxl_batch

#endif /* _CXL_ARROW_ZC_IPC_H_ */
