## PoC IDEA

Allocate arrow data structs directly on CXL.

Show that both hosts can run kernels on them.

## Setup

Host 1 creates the arrow datastruct

Host 2 just gets a pointer but can recreate local structs if needed.

Both run kernels independant.
