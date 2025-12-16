#include <errno.h>   // For errno
#include <stdio.h>   // For perror, fprintf
#include <stdlib.h>  // For malloc, free
#include <string.h>  // For memset, strncpy

// POSIX specific includes for shared memory
#include <fcntl.h>     // For O_CREAT, O_RDWR, O_EXCL
#include <sys/mman.h>  // For mmap, munmap, shm_open, shm_unlink
#include <sys/stat.h>  // For S_IRUSR, S_IWUSR (permissions)
#include <unistd.h>    // For ftruncate, close, getpid

#define API_PRINT_PREFIX "[DISP] "

#include "dispatcher_api.h"
#include "internal/common.h"

void dispatcher_init(MPPHandle* handle, int should_create) {
  assert(handle != NULL);
  handle->is_valid = false;

  bool is_new = shm_create_or_open(&handle->alloc_handle, &handle->alloc_params,
                                   should_create);
  if (!handle->is_valid) {
    LOG_ERR(API_PRINT_PREFIX "shm_create_or_open failed for '%s'.\n",
            handle->alloc_params.path);
  }

  // Create meta block that contains information about the creation
  //
  // Should contain an array of shared mem objects that point to sub/comp queue
  // pairs
  //
  // Create submission / completion queue pair
  //
  shm_obj_t jbm_obj;
  if (is_new) {
    // Allocate space on the board to place our data structures
    jbm_obj = shm_malloc(&handle->alloc_handle, 16384);
  } else {
    // Meta data structure is the first thing that gets created on the shared
    // mem so we just calc the correct offset
    jbm_obj = handle->alloc_handle.base_addr->start_mem;
    if (shm_map_read(&handle->alloc_handle, jbm_obj) == NULL) {
      fprintf(stderr, "shm_map_read failed to map jobBoardState");
      exit(1);
    }
  }

  RingBearer* rb = shm_obj_ptr_data(handle->alloc_handle.base_addr, jbm_obj);
  // If magic values are broken we need to recreate everything
  if (!(rb->_start_magic == JBM_VALID_MAGIC &&
        rb->_end_magic == JBM_VALID_MAGIC_2)) {
    if (!is_new) {
      fprintf(stderr, "invalid magic but not newly created?");
      exit(1);
    }

    LOG_INF(API_PRINT_PREFIX "invalid magic found. Recreating...\n", "");

    rb->_start_magic = JBM_VALID_MAGIC;

    memset(&rb->queue_pairs, 0, MAX_CONCURRENT_HOSTS * sizeof(QueuePair));

    rb->_end_magic = JBM_VALID_MAGIC;
  }

  handle->handle_id = atomic_fetch_add(&rb->next_handle_id, 1);
  handle->is_owner = is_new;
  handle->is_valid = true;

#ifdef ENABLE_LOGS
  print_MPPHandle(handle);
#endif
}

job_id_t dispatcher_submit_jobs(const MPPHandle* handle, DispatchaBatch* jobs) {
  assert(handle != NULL);
  assert(jobs != NULL);

  // Iterate the array of jobs and post them to the submission queue

  return INVALID_JOB_ID;
}

int dispatcher_job_state(const MPPHandle* handle, job_id_t job_id) {
  assert(handle != NULL);
  assert(job_id != INVALID_JOB_ID);

  // Check state of given job_id

  return TASK_STATUS_INVALID;
}

int dispatcher_job_wait(const MPPHandle* handle, int64_t job_id) {
  assert(handle != NULL);
  assert(job_id != INVALID_JOB_ID);

  // wait until the job with the given id is found in the submission queue

  return TASK_STATUS_INVALID;
}

void dispatcher_close(MPPHandle* handle, int unlink_on_close) {
  assert(handle != NULL);
  (void)unlink_on_close;
  // close connection to the board
}
