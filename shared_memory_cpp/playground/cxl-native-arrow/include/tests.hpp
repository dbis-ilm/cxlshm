#pragma once

#include <cstdint>
#include <cstdlib>
#include <cstring>

#include <memory>
#include <shm-cxl.hpp>

#include <arrow/api.h>
#include <arrow/ipc/api.h>
#include <arrow/memory_pool.h>
#include <arrow/pretty_print.h>

#include "arrow/array/array_base.h"
#include "arrow/record_batch.h"
#include "shm_cxl.h"

namespace poc {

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
          "int64",
          [](auto *arrow_cxl_mem_pool) {
            auto schema = arrow::schema({arrow::field("v", arrow::int64())});
            auto builder =
                std::make_unique<arrow::Int64Builder>(arrow_cxl_mem_pool);
            (void)builder->AppendValues({1, 2, 3, 4, 5});
            std::shared_ptr<arrow::Array> array;
            (void)builder->Finish(&array);
            return arrow::RecordBatch::Make(schema, 5, {array});
          },
      },
      {
          2,
          "nulls",
          [](auto *arrow_cxl_mem_pool) {
            auto schema = arrow::schema({arrow::field("v", arrow::int64())});
            auto builder =
                std::make_unique<arrow::Int64Builder>(arrow_cxl_mem_pool);
            (void)builder->AppendValues({10, 20, 30});
            (void)builder->AppendNulls(1);
            (void)builder->AppendValues({40, 50});
            std::shared_ptr<arrow::Array> array;
            (void)builder->Finish(&array);
            return arrow::RecordBatch::Make(schema, 5, {array});
          },
      },
      {3, "multi-col",
       [](auto *arrow_cxl_mem_pool) {
         auto schema = arrow::schema({arrow::field("a", arrow::int64()),
                                      arrow::field("b", arrow::float64()),
                                      arrow::field("c", arrow::boolean())});
         auto b_a = std::make_unique<arrow::Int64Builder>(arrow_cxl_mem_pool);
         (void)b_a->AppendValues({1, -2, 3, 4, 5});
         auto b_b = std::make_unique<arrow::FloatBuilder>(arrow_cxl_mem_pool);
         (void)b_b->AppendValues({1.5, -2.5, 0.0, 3.25, 4.75});
         auto b_c = std::make_unique<arrow::BooleanBuilder>(arrow_cxl_mem_pool);
         std::vector<bool> vals = {true, false, true, true, false};
         (void)b_c->AppendValues(vals);
         std::shared_ptr<arrow::Array> array_a, array_b, array_c;
         (void)b_a->Finish(&array_a);
         (void)b_b->Finish(&array_b);
         (void)b_c->Finish(&array_c);
         return arrow::RecordBatch::Make(schema, 5,
                                         {array_a, array_b, array_c});
       }},
      {
          4,
          "strings",
          [](auto *arrow_cxl_mem_pool) {
            auto schema = arrow::schema({arrow::field("s", arrow::utf8())});
            auto builder =
                std::make_unique<arrow::StringBuilder>(arrow_cxl_mem_pool);
            (void)builder->Append("hello");
            (void)builder->Append("world");
            (void)builder->Append("");
            (void)builder->AppendNull();
            (void)builder->Append("a");
            std::shared_ptr<arrow::Array> array;
            (void)builder->Finish(&array);
            return arrow::RecordBatch::Make(schema, 5, {array});
          },
      },
      {5, "nested",
       [](auto *arrow_cxl_mem_pool) {
         auto schema = arrow::schema({arrow::field(
             "l", arrow::list(arrow::field("item", arrow::int64())))});
         auto builder = std::make_unique<arrow::ListBuilder>(
             arrow_cxl_mem_pool,
             std::make_unique<arrow::Int64Builder>(arrow_cxl_mem_pool));
         (void)builder->Append();   // list 0: empty
         (void)builder->Append();   // list 1 opens
         (void)builder->Append(42); // list 1: [42]
         (void)builder->Append();   // list 2 opens
         (void)builder->Append(1);  // list 2: [1
         (void)builder->Append(2);  //        [1,2
         (void)builder->Append(3);  //        [1,2,3]
         (void)builder->Append();   // list 3: empty
         std::shared_ptr<arrow::Array> array;
         (void)builder->Finish(&array);
         return arrow::RecordBatch::Make(schema, 4, {array});
       }},
      //{6, "dict", t3_build},
      {7, "slice",
       [](auto *arrow_cxl_mem_pool) {
         auto schema = arrow::schema({arrow::field("v", arrow::int64())});
         auto b = std::make_unique<arrow::Int64Builder>(arrow_cxl_mem_pool);
         std::vector<int64_t> vals;
         vals.reserve(100);
         for (int i = 0; i < 100; i++)
           vals.push_back(i);
         (void)b->AppendValues(vals);
         std::shared_ptr<arrow::Array> full;
         (void)b->Finish(&full);
         auto sliced = full->Slice(37, 50);
         return arrow::RecordBatch::Make(schema, 50, {sliced});
       }},
      {8, "boundaries1",
       [](auto *arrow_cxl_mem_pool) {
         auto schema =
             arrow::schema({arrow::field("zero", arrow::int64()),
                            arrow::field("empty_str", arrow::utf8())});
         auto b0 = std::make_unique<arrow::Int64Builder>(arrow_cxl_mem_pool);
         auto b1 = std::make_unique<arrow::StringBuilder>(arrow_cxl_mem_pool);
         std::shared_ptr<arrow::Array> a0, a1;
         (void)b0->Finish(&a0);
         (void)b1->Finish(&a1);
         return arrow::RecordBatch::Make(schema, 0, {a0, a1});
       }},
      {9, "boundaries2",
       [](auto *arrow_cxl_mem_pool) {
         auto schema = arrow::schema(
             {arrow::field("exact64", arrow::int64()), // 8 * 8 = 64 B values
              arrow::field("cl65", arrow::int8()),     // 65 B -> 2 cachelines
              arrow::field("cl63", arrow::int8())});   // 63 B -> 1 cacheline
         auto b2 = std::make_unique<arrow::Int64Builder>(arrow_cxl_mem_pool);
         (void)b2->AppendValues(std::vector<int64_t>{1, 2, 3, 4, 5, 6, 7, 8});
         auto b3 = std::make_unique<arrow::Int8Builder>(arrow_cxl_mem_pool);
         (void)b3->AppendValues(std::vector<int8_t>(65, 1));
         auto b4 = std::make_unique<arrow::Int8Builder>(arrow_cxl_mem_pool);
         (void)b4->AppendValues(std::vector<int8_t>(63, 1));
         std::shared_ptr<arrow::Array> a2, a3, a4;
         (void)b2->Finish(&a2);
         (void)b3->Finish(&a3);
         (void)b4->Finish(&a4);
         // columns disagree on length (8/65/63) — deliberately; this is a
         // buffer-shape test, not a row-consistency test
         return arrow::RecordBatch::Make(schema, 65, {a2, a3, a4});
       }},
      {10, "100MB",
       [](auto *arrow_cxl_mem_pool) {
         // TODO fails with OOM
         auto schema = arrow::schema({arrow::field("v", arrow::int64())});
         const int64_t n = 100 * 1024 * 1024 / 8; // 12.5M rows = 100 MB values
         auto buf =
             arrow::AllocateBuffer(n * 8, arrow_cxl_mem_pool).ValueOrDie();
         auto *dst = reinterpret_cast<int64_t *>(buf->mutable_data());
         for (int64_t i = 0; i < n; i++) {
           dst[i] = i * 7;
         }
         auto data = std::make_shared<arrow::ArrayData>(
             arrow::int64(), n,
             std::vector<std::shared_ptr<arrow::Buffer>>{nullptr,
                                                         std::move(buf)});
         auto array = arrow::MakeArray(std::move(data));
         return arrow::RecordBatch::Make(schema, n, {array});
       }},
  };
}

} // namespace poc
