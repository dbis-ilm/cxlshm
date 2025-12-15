#include <errno.h>  // For errno
#include <stdbool.h>
#include <stdio.h>   // For perror, fprintf
#include <stdlib.h>  // For malloc, free
#include <string.h>  // For memset, strncpy
#include <time.h>    // For nanosleep
#include <unistd.h>  // For sleep on Unix

// POSIX specific includes for shared memory
#include <fcntl.h>     // For O_RDWR
#include <sys/mman.h>  // For mmap, munmap, shm_open, shm_unlink
#include <sys/stat.h>  // For S_IRUSR, S_IWUSR (permissions)
#include <unistd.h>    // For ftruncate, close, getpid

#include "executor_api.h"
#include "internal/debug_helper.h"
#include "internal/job_board.h"
#include "smm/allocator.h"

#define API_PRINT_PREFIX "[EXEC] "

// --- Executor API Implementation ---

void executor_init(JobBoardHandle* jbh) {
  if (!jbh) {
    LOG_ERR(API_PRINT_PREFIX "invalid job board handle.\n", " ");
    return;
  }

  jbh->is_valid = false;

  bool is_new = shm_create_or_open(jbh, false);
  if (!jbh->is_valid) {
    LOG_ERR(API_PRINT_PREFIX "shm_create_or_open failed for '%s'.\n",
            jbh->alloc_params.path);
  }

  if (job_board_init(jbh, false) != 0) {
    perror("job_board_init failed");
    exit(1);
  }

  return;
}

Job* executor_job_wait(const JobBoardHandle* handle) {
  if (handle == NULL) {
    LOG_ERR(API_PRINT_PREFIX "[%u] executor_job_wait error: Invalid handle.\n",
            handle ? handle->instance_board_id : 0);
    return NULL;
  }
  if (!handle->jb_state || !handle->tasks) {
    LOG_ERR(API_PRINT_PREFIX
            "[%u] executor_job_wait error: Invalid handle jb_state or tasks.\n",
            handle->instance_board_id);
    return NULL;
  }

  LOG_INF(API_PRINT_PREFIX "[%u] scanning for job...\n",
          handle->instance_board_id);

  // Polling loop to find an available job
  while (1) {
    // print_board_state(handle);

    for (size_t i = 0; i < shm_get_job_num(handle); i++) {
    check_has_deps:
      for (int dep_jobs_idx = 0; dep_jobs_idx < MAX_DEPENDANT_JOBS;
           dep_jobs_idx++) {
        job_id_t dependant_job = handle->tasks[i].state.dep_ids[dep_jobs_idx];
        if (handle->tasks[i].state.dep_ids[dep_jobs_idx] == 0) {
          goto aquire_job;
        } else {
          // Check if the dependant job has been finished
          for (size_t j = 0; j < shm_get_job_num(handle); j++) {
            if (j == i) {
              continue;
            }
            if (handle->tasks[j].meta.task_id == dependant_job) {
              job_status_t job_State =
                  atomic_load(&handle->tasks[j].state.status);
              // Make sure that the job j has been finished
              switch (job_State) {
                case TASK_STATUS_FINISHED:
                  // j is finished so we can grab the job that has job j as a
                  // dependency
                  goto aquire_job;
                case TASK_STATUS_POSTED:
                  // j might have another dependency
                  i = j;
                  goto check_has_deps;
                // j might be in any other state that does not allow running
                // this job right now
                default:
                  break;
              }
            }
          }
          // NOTE this only works for single dependency jobs ... make this
          // generic!
          LOG_INF(API_PRINT_PREFIX
                  "[%u] unable to find finished dependant job with id %u.\n",
                  handle->instance_board_id, dependant_job);
          continue;
        }
      }

    aquire_job:
      job_status_t expected_status = TASK_STATUS_POSTED;
      // Claim posted task
      // CRITICAL SYNC SECTION
      if (atomic_compare_exchange_strong(&handle->tasks[i].state.status,
                                         &expected_status,
                                         TASK_STATUS_IN_PROGRESS)) {
        // No longer critical

        // TODO maybe update the whole cacheline atomicly instead of each value?
        // TODO this is not required to be atomic?
        // The guard is the previous compare exchange so no other process should
        // be able to be in here for the same task so we could just update the
        // rest of the data without using atomics?
        handle->tasks[i].state.executor_id = handle->instance_board_id;
        atomic_store(&handle->tasks[i].state.watchdog_timeout,
                     time(NULL) + WDT_DEF_SECONDS_INCREMENT);

        // map the shared mem input object if the are set
        if (handle->tasks[i].meta._params != 0) {
          shm_map_read(&handle->alloc_handle, handle->tasks[i].meta._params);
        }

        // LOG_INF( API_PRINT_PREFIX "[%llu] claimed job %llu from slot %zu.\n",
        // handle->instance_board_id, handle->tasks[i].meta.task_id, i);

        return &handle->tasks[i];  // Return pointer to the claimed task
      }
    }

    // LOG_INF( API_PRINT_PREFIX "[%u] none found. Sleeping\n",
    // handle->instance_board_id);

    // No job found, wait a bit before polling again
    struct timespec ts = {.tv_sec = 0, .tv_nsec = 10000000};  // 10ms
    nanosleep(&ts, NULL);
    // sleep(10);
  }
}

int executor_wd_reset(const JobBoardHandle* handle, Job* task) {
  if (!handle || !task) {
    LOG_ERR(API_PRINT_PREFIX
            "[%u] executor_wd_reset error: Invalid handle or task.\n",
            handle ? handle->instance_board_id : 0);
    return -1;
  }

  atomic_store(&task->state.watchdog_timeout,
               time(NULL) + WDT_DEF_SECONDS_INCREMENT);

  return 0;
}

int executor_finish_job(const JobBoardHandle* handle, Job* task,
                        uint32_t result_code, void* result_payload) {
  if (!handle || !task) {
    LOG_ERR(API_PRINT_PREFIX
            "[%u] executor_finish_job error: Invalid handle or task.\n",
            handle ? handle->instance_board_id : 0);
    return -1;
  }

  // Only allow finishing if current status is IN_PROGRESS
  job_status_t expected_status = TASK_STATUS_IN_PROGRESS;
  job_status_t result_status =
      result_code == LIB_SUCCESS ? TASK_STATUS_FINISHED : TASK_STATUS_CANCELD;

  if (atomic_compare_exchange_strong(&task->state.status, &expected_status,
                                     result_status)) {
    task->state.result_code = result_code;
    task->meta.result_payload = result_payload;

    LOG_INF(API_PRINT_PREFIX
            "[%u] Executor finished task %u with status %u and result code %u. "
            "Result: '%s'\n",
            handle->instance_board_id, task->meta.task_id, result_status,
            result_code, (char*)task->meta.result_payload);
    return 0;
  } else {
    LOG_ERR(API_PRINT_PREFIX
            "[%u] executor_finish_job error: Job %u not in expected "
            "TASK_STATUS_IN_PROGRESS state.\n",
            handle->instance_board_id, task->meta.task_id);
    return -1;
  }
}

void executor_close(JobBoardHandle* handle) {
  if (!handle) {
    LOG_ERR(API_PRINT_PREFIX "[%u] executor_close error: Invalid handle.\n",
            handle ? handle->instance_board_id : 0);
    return;
  }

  LOG_INF(API_PRINT_PREFIX "[%s:%u] closing board connection\n",
          handle->alloc_params.path, handle->instance_board_id);

  shm_close(handle, 0);
}
