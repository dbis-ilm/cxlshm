#pragma once
// Fixed mock lineitem + TPC-H Q1 (reduced): WHERE shipdate <= D,
// GROUP BY returnflag, linestatus -> SUM(qty), SUM(ext), SUM(ext*(1-disc)),
// COUNT.

#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <map>
#include <memory>
#include <vector>

#include <arrow/api.h>
#include <arrow/util/logging.h>

namespace poc {

constexpr int32_t DATE_LO = 0, DATE_HI = 2000; // mock date domain (days)
constexpr int32_t DEFAULT_DATE_LIMIT = 1600;   // ~80 % pass the filter

inline std::shared_ptr<arrow::Schema> q1_schema() {
  return arrow::schema({
      arrow::field("l_quantity", arrow::float64()),
      arrow::field("l_extendedprice", arrow::float64()),
      arrow::field("l_discount", arrow::float64()),
      arrow::field("l_shipdate", arrow::int32()),
      arrow::field("l_returnflag", arrow::int8()),
      arrow::field("l_linestatus", arrow::int8()),
  });
}

using clk = std::chrono::steady_clock;
inline double ms_since(clk::time_point t) {
  return std::chrono::duration<double, std::milli>(clk::now() - t).count();
}

// Deterministic mock lineitem. Same rank + same args => same rows in both
// engines, which is what makes the cross-engine result hash comparison work.
class LineitemGen {
public:
  explicit LineitemGen(uint64_t rank)
      : state_((0x9E3779B97F4A7C15ull * (rank + 1)) | 1) {}

  arrow::Result<std::shared_ptr<arrow::RecordBatch>>
  next(int64_t rows, arrow::MemoryPool *pool) {
    arrow::DoubleBuilder qty(pool), ext(pool), disc(pool);
    arrow::Int32Builder date(pool);
    arrow::Int8Builder flag(pool), status(pool);
    static const int8_t FLAGS[] = {'A', 'N', 'R'};
    static const int8_t STATS[] = {'O', 'F'};
    for (int64_t i = 0; i < rows; ++i) {
      double q = 1.0 + double(rnd() % 50);
      double e = double(1000 + rnd() % 1000000) / 100.0;
      double d = double(rnd() % 50) / 100.0;
      int32_t s = DATE_LO + int32_t(rnd() % (DATE_HI - DATE_LO));
      int8_t f = FLAGS[rnd() % 3];
      int8_t st = STATS[rnd() % 2];
      ARROW_RETURN_NOT_OK(qty.Append(q));
      ARROW_RETURN_NOT_OK(ext.Append(e));
      ARROW_RETURN_NOT_OK(disc.Append(d));
      ARROW_RETURN_NOT_OK(date.Append(s));
      ARROW_RETURN_NOT_OK(flag.Append(f));
      ARROW_RETURN_NOT_OK(status.Append(st));
    }
    arrow::ArrayVector cols(6);
    ARROW_RETURN_NOT_OK(qty.Finish(&cols[0]));
    ARROW_RETURN_NOT_OK(ext.Finish(&cols[1]));
    ARROW_RETURN_NOT_OK(disc.Finish(&cols[2]));
    ARROW_RETURN_NOT_OK(date.Finish(&cols[3]));
    ARROW_RETURN_NOT_OK(flag.Finish(&cols[4]));
    ARROW_RETURN_NOT_OK(status.Finish(&cols[5]));
    return arrow::RecordBatch::Make(q1_schema(), rows, std::move(cols));
  }

private:
  uint64_t rnd() { // xorshift64*
    state_ ^= state_ >> 12;
    state_ ^= state_ << 25;
    state_ ^= state_ >> 27;
    return state_ * 0x2545F4914F6CDD1Dull;
  }
  uint64_t state_;
};

template <typename A> inline const A &col(const arrow::RecordBatch &b, int i) {
  return static_cast<const A &>(*b.column(i));
}

template <typename T>
inline std::shared_ptr<arrow::Array>
take_col(const arrow::RecordBatch &in, int c, const std::vector<int64_t> &keep,
         arrow::MemoryPool *pool) {
  using A = typename arrow::CTypeTraits<T>::ArrayType;
  using B = typename arrow::CTypeTraits<T>::BuilderType;
  const A &src = col<A>(in, c);
  B b(pool);
  ARROW_CHECK_OK(b.Reserve(int64_t(keep.size())));
  for (int64_t i : keep)
    ARROW_CHECK_OK(b.Append(src.Value(i)));
  std::shared_ptr<arrow::Array> out;
  ARROW_CHECK_OK(b.Finish(&out));
  return out;
}

inline arrow::Result<std::shared_ptr<arrow::RecordBatch>>
filter_q1(const arrow::RecordBatch &in, int32_t date_limit,
          arrow::MemoryPool *pool) {
  const auto &dates = col<arrow::Int32Array>(in, 3);
  std::vector<int64_t> keep;
  keep.reserve(dates.length());
  for (int64_t i = 0; i < dates.length(); ++i)
    if (dates.Value(i) <= date_limit)
      keep.push_back(i);

  arrow::ArrayVector cols;
  cols.push_back(take_col<double>(in, 0, keep, pool));
  cols.push_back(take_col<double>(in, 1, keep, pool));
  cols.push_back(take_col<double>(in, 2, keep, pool));
  cols.push_back(take_col<int32_t>(in, 3, keep, pool));
  cols.push_back(take_col<int8_t>(in, 4, keep, pool));
  cols.push_back(take_col<int8_t>(in, 5, keep, pool));
  return arrow::RecordBatch::Make(in.schema(), int64_t(keep.size()),
                                  std::move(cols));
}

// Hash agg: key = returnflag<<8 | linestatus.
struct AggState {
  double qty = 0, ext = 0, ext_disc = 0;
  int64_t count = 0;
};
struct Q1Result {
  std::map<uint16_t, AggState> groups;
};

inline void agg_update(const arrow::RecordBatch &b, Q1Result &res) {
  const auto &qty = col<arrow::DoubleArray>(b, 0);
  const auto &ext = col<arrow::DoubleArray>(b, 1);
  const auto &disc = col<arrow::DoubleArray>(b, 2);
  const auto &flag = col<arrow::Int8Array>(b, 4);
  const auto &stat = col<arrow::Int8Array>(b, 5);
  for (int64_t i = 0; i < b.num_rows(); ++i) {
    auto &s = res.groups[(uint16_t(uint8_t(flag.Value(i))) << 8) |
                         uint16_t(uint8_t(stat.Value(i)))];
    s.qty += qty.Value(i);
    s.ext += ext.Value(i);
    s.ext_disc += ext.Value(i) * (1.0 - disc.Value(i));
    s.count++;
  }
}

inline uint64_t result_hash(const Q1Result &r) { // FNV-1a over group bytes
  uint64_t h = 1469598103934665603ull;
  auto mix = [&h](uint64_t v) {
    for (int i = 0; i < 8; ++i) {
      h = (h ^ ((v >> (8 * i)) & 0xFF)) * 1099511628211ull;
    }
  };
  for (const auto &[k, s] : r.groups) {
    uint64_t bits;
    mix(k);
    std::memcpy(&bits, &s.qty, 8);
    mix(bits);
    std::memcpy(&bits, &s.ext, 8);
    mix(bits);
    std::memcpy(&bits, &s.ext_disc, 8);
    mix(bits);
    mix(uint64_t(s.count));
  }
  return h;
}

inline void print_result(const Q1Result &r) {
  printf("flag status sum_qty sum_extprice sum_ext_disc_price count\n");
  for (const auto &[k, s] : r.groups) {
    printf("%c     %c     %.2f  %.2f  %.2f  %ld\n", char(k >> 8),
           char(k & 0xFF), s.qty, s.ext, s.ext_disc, (long)s.count);
  }
}

struct CsvRow {
  const char *engine;
  int rank;
  const char *phase;
  double ms;
  int64_t bytes;
};
inline void csv(const CsvRow &r) {
  printf("%s,%d,%s,%.3f,%ld\n", r.engine, r.rank, r.phase, r.ms, r.bytes);
}

} // namespace poc
