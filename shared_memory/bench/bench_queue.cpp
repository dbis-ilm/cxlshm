/*
===------------------------------------------===

Sources:
https://max0x7ba.github.io/atomic_queue/html/benchmarks.html
https://max0x7ba.github.io/atomic_queue/

===------------------------------------------===
*/
 
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>

#include "internal/job_board.h"
#include "smm/allocator.h"

#define TEST_BOARD_NAME "/bench_queue"
#define JOBS 1000000

size_t param_jobs;
size_t param_thread_count;

FILE* log_file;
_Atomic(uint8_t) thread_id = 0;

static void* scheduler_func(void* args) {
  (void)args;

  uint8_t local_thread_id = atomic_fetch_add(&thread_id, 1);

  shared_mem_allocator_handle handle = {};
  shared_mem_allocator_init_params params = {.path = TEST_BOARD_NAME,
                                             .size_bytes = 4194304};
  bool is_new = shm_alloctor_init(&handle, &params);
  if (!shm_alloc_handle_valid(&handle)) {
    fprintf(stderr,"shm_alloctor_init failed to produce valid allocator handle");
    exit(1);
  }
  assert(is_new);

  MPPHandle h = {.alloc_handle = handle, .alloc_params = params};
  if (job_queues_init(&h, true) != 0) {
    fprintf(stderr,"job_queues_init failed");
    exit(1);
  }

  size_t job_counter = 0;
  while (job_counter <= param_jobs) {
    // Create a job

    // Submit the job

    // Wait for it to be run

    job_counter += 1;
  }

  return NULL;
}

static void* exec_func(void* args) {
  (void)args;

  uint8_t local_thread_id = atomic_fetch_add(&thread_id, 1);

  shared_mem_allocator_handle handle = {};
  shared_mem_allocator_init_params params = {.path = TEST_BOARD_NAME,
                                             .size_bytes = 4194304};
  bool is_new = shm_alloctor_init(&handle, &params);
  if (!shm_alloc_handle_valid(&handle)) {
    fprintf(stderr,"shm_alloctor_init failed to produce valid allocator handle");
    exit(1);
  }
  assert(!is_new);

  MPPHandle h = {.alloc_handle = handle, .alloc_params = params};
  if (job_queues_init(&h, false) != 0) {
    fprintf(stderr,"job_queues_init failed");
    exit(1);
  }

  size_t job_counter = 0;
  while (job_counter <= param_jobs) {
    // Create a job

    // Submit the job

    // Wait for it to be run

    job_counter += 1;
  }

  return NULL;
}

int main() {
  param_thread_count = 4;
  param_jobs = 1000000;

  printf("Running queue Benchmark...\n\n");

  // Setup a size that we map
  shm_unlink(TEST_BOARD_NAME);

  remove("bench_queue_res.csv");

  log_file = fopen("bench_queue_res.csv", "a");
  fprintf(log_file, "thread_id, shm_malloc(ns), bytes \n");

  // Start the threads
  pthread_t child_ids[param_thread_count];
  for (int i = 0; i < param_thread_count; i++) {
    int res = pthread_create(&child_ids[i], NULL,
                             i == 0 ? scheduler_func : exec_func, NULL);
    if (res != 0) {
      fprintf(stderr,"pthread_create failed");
      exit(1);
    }
  }

  // Wait for them to be finished
  for (int i = 0; i < param_thread_count; i++) {
    int res = pthread_join(child_ids[i], NULL);
    if (res != 0) {
      fprintf(stderr,"pthread_join failed");
      exit(1);
    }
  }

  // Collect and present data
  // TODO

  return 0;
}