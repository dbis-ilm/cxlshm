// Path A (baseline): scan in local DRAM, exchange via Arrow IPC serialization
// over MPI. Plan: MockScan -> Filter -> Exchange -> HashAgg(rank 0).
//
// Run: mpirun -np <N> ./db-mpi [rows_per_rank] [batch_rows] [date_limit]

#include <cstdlib>

#include <mpi.h>

#include <arrow/api.h>
#include <arrow/io/memory.h>
#include <arrow/ipc/reader.h>
#include <arrow/ipc/writer.h>
#include <arrow/result.h>

#include "lineitem.hpp"

int main(int argc, char **argv) {
  int64_t rows = argc > 1 ? atoll(argv[1]) : 10'000'000;
  int64_t batch = argc > 2 ? atoll(argv[2]) : 8192;
  int32_t date_limit = argc > 3 ? atoi(argv[3]) : poc::DEFAULT_DATE_LIMIT;

  MPI_Init(&argc, &argv);
  int rank = 0, size = 0;
  MPI_Comm_rank(MPI_COMM_WORLD, &rank);
  MPI_Comm_size(MPI_COMM_WORLD, &size);

  auto pool = arrow::default_memory_pool();
  auto schema = poc::q1_schema();
  const int64_t num_batches = (rows + batch - 1) / batch;

  double t_scan = 0, t_filter = 0, t_ser = 0, t_send = 0, t_recv = 0,
         t_deser = 0, t_agg = 0;
  int64_t bytes_net = 0, n_rows = 0;
  poc::Q1Result res;

  if (rank != 0) {
    poc::LineitemGen gen(rank);
    for (int64_t i = 0; i < num_batches; ++i) {
      auto t = poc::clk::now();
      auto b = gen.next(batch, pool).ValueOrDie();
      t_scan += poc::ms_since(t); t = poc::clk::now();

      auto f = poc::filter_q1(*b, date_limit, pool).ValueOrDie();
      t_filter += poc::ms_since(t); t = poc::clk::now();

      auto out = arrow::io::BufferOutputStream::Create(1 << 20, pool).ValueOrDie();
      auto wopts = arrow::ipc::IpcWriteOptions::Defaults();
      ARROW_CHECK_OK(arrow::ipc::WriteRecordBatch(*f, out.get(), &wopts));
      auto buf = out->Finish().ValueOrDie();
      t_ser += poc::ms_since(t); t = poc::clk::now();

      int64_t len = buf->size();
      // shortcut: MPI count is int, so batch payload must stay < 2 GiB;
      // upgrade to chunked sends if batch_rows ever grows that far.
      MPI_Send(&len, 1, MPI_INT64_T, 0, 1, MPI_COMM_WORLD);
      MPI_Send(const_cast<uint8_t *>(buf->data()), int(len), MPI_BYTE, 0, 2,
               MPI_COMM_WORLD);
      t_send += poc::ms_since(t);
      bytes_net += len;
      n_rows += f->num_rows();
    }
  } else {
    auto ropts = arrow::ipc::IpcReadOptions::Defaults();
    for (int src = 1; src < size; ++src) {
      for (int64_t i = 0; i < num_batches; ++i) {
        auto t = poc::clk::now();
        int64_t len = 0;
        MPI_Recv(&len, 1, MPI_INT64_T, src, 1, MPI_COMM_WORLD, MPI_STATUS_IGNORE);
        auto ab = arrow::AllocateBuffer(len, pool).ValueOrDie();
        MPI_Recv(ab->mutable_data(), int(len), MPI_BYTE, src, 2, MPI_COMM_WORLD,
                 MPI_STATUS_IGNORE);
        t_recv += poc::ms_since(t); t = poc::clk::now();

        std::shared_ptr<arrow::Buffer> buf(std::move(ab));
        arrow::io::BufferReader rd(buf);
        std::shared_ptr<arrow::RecordBatch> rb;
        ARROW_ASSIGN_OR_RAISE(rb,
            arrow::ipc::ReadRecordBatch(*schema, nullptr, ropts, &rd));
        t_deser += poc::ms_since(t); t = poc::clk::now();

        poc::agg_update(*rb, res);
        t_agg += poc::ms_since(t);
        bytes_net += len;
        n_rows += rb->num_rows();
      }
    }
  }

  printf("engine,rank,phase,ms,bytes\n");
  poc::csv({"mpi", rank, "scan", t_scan, 0});
  poc::csv({"mpi", rank, "filter", t_filter, 0});
  poc::csv({"mpi", rank, "ipc_serialize", t_ser, bytes_net});
  poc::csv({"mpi", rank, "net_transfer", t_send + t_recv, bytes_net});
  poc::csv({"mpi", rank, "ipc_deserialize", t_deser, 0});
  poc::csv({"mpi", rank, "aggregate", t_agg, 0});
  poc::csv({"mpi", rank, "filtered_rows", 0, n_rows});

  if (rank == 0) {
    poc::print_result(res);
    printf("RESULT_HASH %016lx\n", (unsigned long)poc::result_hash(res));
  }
  MPI_Finalize();
  return 0;
}
