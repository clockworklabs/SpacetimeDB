```

BenchmarkDotNet v0.14.0, Fedora Linux 43 (Toolbx Container Image)
AMD Ryzen 9 9950X, 1 CPU, 32 logical and 16 physical cores
.NET SDK 10.0.109
  [Host] : .NET 8.0.25 (8.0.2526.11203), X64 RyuJIT AVX-512F+CD+BW+DQ+VL+VBMI

Job=InProcess  Toolchain=InProcessEmitToolchain  

```
| Method               | InvocationCount | UnrollFactor | RowCount | Listeners | Mean        | Error      | StdDev     | Gen0     | Gen1     | Gen2     | Allocated   |
|--------------------- |---------------- |------------- |--------- |---------- |------------:|-----------:|-----------:|---------:|---------:|---------:|------------:|
| **InsertDeleteUsers**    | **Default**         | **16**           | **100**      | **False**     |    **43.73 μs** |   **0.344 μs** |   **0.322 μs** |   **5.4932** |   **0.7324** |        **-** |     **90.5 KB** |
| InsertDeleteMessages | Default         | 16           | 100      | False     |    42.46 μs |   0.848 μs |   0.833 μs |   4.1504 |   0.4883 |        - |    68.63 KB |
| UpdateUsers          | 1               | 1            | 100      | False     |   109.94 μs |   6.822 μs |  19.791 μs |        - |        - |        - |   139.94 KB |
| **InsertDeleteUsers**    | **Default**         | **16**           | **100**      | **True**      |    **44.10 μs** |   **0.258 μs** |   **0.229 μs** |   **5.4932** |   **0.6714** |        **-** |     **90.5 KB** |
| InsertDeleteMessages | Default         | 16           | 100      | True      |    42.68 μs |   0.142 μs |   0.126 μs |   4.1504 |   0.4272 |        - |    68.63 KB |
| UpdateUsers          | 1               | 1            | 100      | True      |    64.32 μs |   0.965 μs |   0.806 μs |        - |        - |        - |   139.94 KB |
| **InsertDeleteUsers**    | **Default**         | **16**           | **10000**    | **False**     | **7,241.61 μs** | **143.119 μs** | **243.026 μs** | **710.9375** | **703.1250** | **398.4375** |  **8631.47 KB** |
| InsertDeleteMessages | Default         | 16           | 10000    | False     | 6,418.44 μs | 131.306 μs | 387.158 μs | 351.5625 | 343.7500 | 171.8750 |   6443.2 KB |
| UpdateUsers          | 1               | 1            | 10000    | False     | 7,110.86 μs | 141.843 μs | 292.930 μs |        - |        - |        - | 13475.08 KB |
| **InsertDeleteUsers**    | **Default**         | **16**           | **10000**    | **True**      | **8,368.51 μs** | **166.650 μs** | **396.061 μs** | **484.3750** | **468.7500** | **171.8750** |   **8630.5 KB** |
| InsertDeleteMessages | Default         | 16           | 10000    | True      | 6,597.12 μs | 128.574 μs | 192.444 μs | 335.9375 | 328.1250 | 156.2500 |  6443.04 KB |
| UpdateUsers          | 1               | 1            | 10000    | True      | 7,345.65 μs | 142.744 μs | 204.719 μs |        - |        - |        - | 13475.08 KB |
