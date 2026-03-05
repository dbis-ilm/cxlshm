#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <semaphore.h>
#include <errno.h> // For checking specific error codes

#define SEMAPHORE_NAME "poseidon_tasks_mutex_sem_12"

int main()
{
    sem_t *sem;

    // First, try to unlink the semaphore to ensure it's removed if it exists.
    // This is a simple cleanup step.
    if (sem_unlink(SEMAPHORE_NAME) == -1 && errno != ENOENT)
    {
        fprintf(stderr, "sem_unlink");
        // We can continue, as the problem might not be critical
    }

    sem = sem_open(SEMAPHORE_NAME, O_CREAT | O_EXCL, 0666, 0);
    if (sem == SEM_FAILED)
    {
        fprintf(stderr, "sem_open");
        exit(EXIT_FAILURE);
    }

    printf("Waiting for semaphore post...\n");

    // Wait on the semaphore. This call will block until another process posts to the semaphore,
    // incrementing its value to greater than zero.
    if (sem_wait(sem) == -1)
    {
        // Check if the error was due to an interrupt (e.g., Ctrl+C)
        if (errno == EINTR)
        {
            printf("sem_wait was interrupted by a signal. Exiting gracefully.\n");
        }
        else
        {
            fprintf(stderr, "sem_wait");
            exit(EXIT_FAILURE);
        }
    }
    else
    {
        printf("Semaphore posted! Proceeding...\n");
    }

    // Close the semaphore. This decrements the reference count to the semaphore.
    if (sem_close(sem) == -1)
    {
        fprintf(stderr, "sem_close");
        exit(EXIT_FAILURE);
    }

    // Unlink the semaphore to remove it from the system. This should be a part of
    // the graceful shutdown process for the process that created it.
    if (sem_unlink(SEMAPHORE_NAME) == -1)
    {
        fprintf(stderr, "sem_unlink");
    }

    return 0;
}