#pragma once

#include <cstdio>
#include <map>
#include <string>
#include <vector>

#ifdef POC_WITH_PERFCPP
#include <perfcpp/event_counter.hpp>
#endif

namespace poc {

class PhaseCounters {
public:
  explicit PhaseCounters([[maybe_unused]] const std::vector<std::string> &events) {
#ifdef POC_WITH_PERFCPP
    try {
      ec_.emplace();
      ec_->add(events);
      ec_->open(); // fail here, not inside a measured region
    } catch (...) {
      fprintf(stderr, "perf counters disabled (check perf_event_paranoid)\n");
      ec_.reset();
    }
#endif
  }

  void start() {
#ifdef POC_WITH_PERFCPP
    if (ec_) ec_->start();
#endif
  }

  void stop(const std::string &phase) {
#ifdef POC_WITH_PERFCPP
    if (!ec_) return;
    ec_->stop();
    for (const auto &[name, value] : ec_->result()) acc_[phase][name] += value;
#endif
  }

  void dump(const char *engine, int rank) const {
    if (acc_.empty()) return;
    printf("engine,rank,phase,event,count\n");
    for (const auto &[phase, counters] : acc_)
      for (const auto &[event, value] : counters)
        printf("%s,%d,%s,%s,%.0f\n", engine, rank, phase.c_str(), event.c_str(), value);
  }

private:
#ifdef POC_WITH_PERFCPP
  std::optional<perf::EventCounter> ec_;
#endif
  std::map<std::string, std::map<std::string, double>> acc_;
};

} // namespace poc
