#pragma once

#include <cstdint>
#include <cstdlib>
#include <cstring>

#include <shm-cxl.hpp>

#include <arrow/api.h>
#include <arrow/ipc/api.h>
#include <arrow/memory_pool.h>
#include <arrow/pretty_print.h>

#include "shm_cxl.h"

// ---- verification: content hash, covers every buffer byte recursively ----
struct Hasher {
  uint64_t h = 0xcbf29ce484222325ULL;
  void mix(uint64_t v) {
    h ^= v;
    h *= 0x100000001b3ULL;
  }
  void bytes(const uint8_t *p, size_t n) {
    for (size_t i = 0; i < n; i += 8) {
      uint64_t v;
      std::memcpy(&v, p + i, std::min<size_t>(8, n - i));
      mix(v);
    }
  }
  void data(const arrow::ArrayData *d) {
    mix(d->length);
    mix(d->null_count);
    mix(d->offset);
    for (auto &b : d->buffers) {
      mix(b ? (uint64_t)b->size() : (uint64_t)-1);
      if (b && b->size() > 0)
        bytes(b->data(), b->size());
    }
    for (auto &c : d->child_data)
      data(c.get());
    if (d->dictionary)
      data(d->dictionary.get());
  }
};
uint64_t batch_hash(const arrow::RecordBatch *b) {
  Hasher h;
  auto sb = arrow::ipc::SerializeSchema(*b->schema()).ValueOrDie();
  h.bytes(sb->data(), sb->size());
  for (int i = 0; i < b->num_columns(); i++) {
    h.data(b->column_data(i).get());
  }
  return h.h;
}

// ---- tests ----
struct TestSpec {
  uint64_t id;
  const char *name;
  std::function<std::shared_ptr<arrow::RecordBatch>(arrow::MemoryPool *)> build;
};

std::vector<TestSpec> tests() {
  return {
      {
          1,
          "T1 int64",
          [](auto *arrow_cxl_mem_pool) {
            auto schema = arrow::schema({arrow::field("v", arrow::int64())});
            auto builder = std::make_unique<arrow::Int64Builder>(arrow_cxl_mem_pool);
            (void)builder->AppendValues({1, 2, 3, 4, 5});
            std::shared_ptr<arrow::Array> array;
            (void)builder->Finish(&array);
            return arrow::RecordBatch::Make(schema, 5, {array});
          },
      },
      {
          2,
          "T2 nulls",
          [](auto *arrow_cxl_mem_pool) {
            auto schema = arrow::schema({arrow::field("v", arrow::int64())});
            auto builder = std::make_unique<arrow::Int64Builder>(arrow_cxl_mem_pool);
            (void)builder->AppendValues({10, 20, 30});
            (void)builder->AppendNulls(1);
            (void)builder->AppendValues({40, 50});
            std::shared_ptr<arrow::Array> array;
            (void)builder->Finish(&array);
            return arrow::RecordBatch::Make(schema, 5, {array});
          },
      },
  };
}
