#pragma once

#include <cstdint>
#include <cstring>
#include <utility>
#include <vector>

#include <shm-cxl.hpp>

#include "cli.hpp"

struct DBDSCfg : Config {
  int64_t delta = 5'000;
  int64_t rows = 10'000;
  int64_t batch = 10'000;

  static void usage(const char *prog) {
    // poc::Config::usage_common(prog);
    fprintf(stderr, "          [--delta N]  values per delta partition\n");
  }

  static DBDSCfg parse_args(int argc, char **argv) {
    DBDSCfg c;
    c.parse(argc, argv);
    for (int i = 1; i < argc; ++i) {
      std::string_view a = argv[i];
      if (a == "--delta") {
        // c.delta = atoll(a);
        continue;
      }
      fprintf(stderr, "unknown flag: %.*s\n", (int)a.size(), a.data());
      usage(argv[0]);
      exit(1);
    }
    return c;
  }
};

namespace cxl_arrow_ds {

// ---- sizes (cachelines, 64 B) -------------------------------------------

// Main capacity: dict_len <= MAIN_CAP, rows <= MAIN_CAP.
// 2^20 rows -> 8 MiB ids + 8 MiB dict per slot, 4 slots fit the 4 GiB
// default segment many times over.
constexpr uint64_t MAIN_CAP = 1u << 20;
constexpr uint64_t DELTA_CAP = 1u << 18; // values per partition
constexpr uint64_t MAX_VERSIONS = 64;    // runtime cap, see check in main

// ---- control lines -------------------------------------------------------

// Written by the merger only. Version is monotone; slot names the current
// main buffer; drained is the highest partition fully consumed by a merge.
constexpr uint64_t MC_MAGIC_IDX = 0, MC_VERSION_IDX = 1, MC_SLOT_IDX = 2,
                   MC_DICT_LEN_IDX = 3, MC_ROWS_IDX = 4, MC_DRAINED_IDX = 5;
constexpr uint64_t MAIN_CTRL_MAGIC = 0x4D41494E43545231ull; // "MAINCTR1"

// Written by host 0 only. filled[p] = values appended to partition p
// (p in {0,1}), done = stream ended.
constexpr uint64_t DC_MAGIC_IDX = 0, DC_FILLED0_IDX = 1, DC_FILLED1_IDX = 2,
                   DC_DONE_IDX = 3;
constexpr uint64_t DELTA_CTRL_MAGIC = 0x44454C5441435452ull; // "DELTACTR"

struct MainCtrl {
  uint64_t *w;
  void publish(uint64_t version, uint64_t slot, uint64_t dict_len,
               uint64_t rows, uint64_t drained) const {
    w[MC_MAGIC_IDX] = MAIN_CTRL_MAGIC;
    w[MC_VERSION_IDX] = version;
    w[MC_SLOT_IDX] = slot;
    w[MC_DICT_LEN_IDX] = dict_len;
    w[MC_ROWS_IDX] = rows;
    w[MC_DRAINED_IDX] = drained;
    range_flush_sync(w, 64);
  }
};

// ---- main store views ----------------------------------------------------

// Main slot p: dictionary at base + p*main_slot_cls, ids right after.
// Both arrays are MAIN_CAP elements; the caller sizes the segment layout.
struct MainSlot {
  int64_t *dict;
  uint32_t *ids;
};

// ---- the kernel's operations --------------------------------------------

// Query: count rows with value == v in main (binary search in the sorted
// dictionary, then scan the id array) plus the active delta partition
// (linear). Returns the id range [first_id, last_id] for the dictionary
// hits and the count; ids are positions in the row id array.
struct QueryResult {
  uint64_t count = 0;
  int64_t dict_pos = -1; // position in the dictionary, -1 if absent
};

inline uint64_t dict_lower_bound(const int64_t *dict, uint64_t len, int64_t v) {
  uint64_t lo = 0, hi = len;
  while (lo < hi) {
    uint64_t mid = lo + (hi - lo) / 2;
    if (dict[mid] < v)
      lo = mid + 1;
    else
      hi = mid;
  }
  return lo;
}

// count of ids == id in ids[0..rows); the kernel's queries are count-only.
inline uint64_t count_id(const uint32_t *ids, uint64_t rows, uint32_t id) {
  uint64_t n = 0;
  for (uint64_t i = 0; i < rows; ++i)
    n += (ids[i] == id);
  return n;
}

// Merge one full delta partition into the inactive main slot and publish.
// old/new are the two main slots, new_slot = 1 - old_slot. Delta values
// must be sorted ascending (the merger sorts the partition first).
// Returns the new main's {dict_len, rows}.
inline std::pair<uint64_t, uint64_t>
merge_partition(const int64_t *delta, uint64_t delta_len,
                const MainSlot &old_main, uint64_t old_dict_len,
                uint64_t old_rows, const MainSlot &new_main,
                CXLSharedSegment &segment) {
  // 1) distinct new values already in the dictionary: count them.
  uint64_t new_from_delta = 0;
  for (uint64_t i = 0; i < delta_len; ++i) {
    if (i > 0 && delta[i] == delta[i - 1])
      continue; // duplicate within the partition
    uint64_t pos = dict_lower_bound(old_main.dict, old_dict_len, delta[i]);
    if (pos == old_dict_len || old_main.dict[pos] != delta[i])
      new_from_delta++;
  }
  const uint64_t new_dict_len = old_dict_len + new_from_delta;

  // 2) merge-walk: old dictionary + new delta values -> new dictionary
  //    (both ascending). old id d maps to the same position unless new
  //    values sort before it, so remap old ids through a prefix offset.
  uint64_t out = 0, old_pos = 0, delta_pos = 0;
  // remap[old_dict_pos] = position in the new dictionary
  static thread_local std::vector<uint32_t> remap;
  remap.resize(old_dict_len);
  uint32_t next_id = 0;
  while (old_pos < old_dict_len || delta_pos < delta_len) {
    const bool take_old =
        delta_pos >= delta_len ||
        (old_pos < old_dict_len && old_main.dict[old_pos] <= delta[delta_pos]);
    if (take_old) {
      new_main.dict[out] = old_main.dict[old_pos];
      remap[old_pos] = next_id++;
      ++old_pos;
    } else {
      new_main.dict[out] = delta[delta_pos];
      ++next_id;
      // skip duplicates of the same new value
      const int64_t v = delta[delta_pos];
      while (delta_pos < delta_len && delta[delta_pos] == v)
        ++delta_pos;
      ++out;
      continue; // id for a new value is assigned implicitly (next_id-1)
    }
    ++out;
  }
  // 3) rebuild the id array: old ids through remap, delta rows appended as
  //    lookups into the new dictionary.
  uint64_t r = 0;
  for (uint64_t i = 0; i < old_rows; ++i) {
    new_main.ids[r++] = remap[old_main.ids[i]];
  }
  for (uint64_t i = 0; i < delta_len; ++i) {
    const uint64_t pos =
        dict_lower_bound(new_main.dict, new_dict_len, delta[i]);
    new_main.ids[r++] = static_cast<uint32_t>(pos);
  }

  // 4) flush the new main before publishing (paper: "flushes the new main
  //    before publishing it").
  const size_t dict_bytes = new_dict_len * sizeof(int64_t);
  const size_t id_bytes = r * sizeof(uint32_t);
  range_flush_sync(new_main.dict, dict_bytes);
  range_flush_sync(new_main.ids, id_bytes);
  (void)segment;
  return {new_dict_len, r};
}

} // namespace poc
