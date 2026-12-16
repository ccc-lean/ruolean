// 沒被接住的 C++ 例外：與 Lean 的 `lean` 主程式相同，印出訊息後以結束碼 1 結束。
//
// Lean 執行期模式下，JIT 的程式（例如 `lean --run` 的 shellMain）會呼叫 libleanshared 的 C++ 函式；
// 它們丟出的 `lean::exception`（例如直譯器的「cannot evaluate `[init]` declaration … in the same
// module」）在原生 `lean` 中由最外層的 catch 接住，在 ruolean 中沒有對應的 catch，原本會 abort。
#include <cstdio>
#include <cstdlib>
#include <exception>

static void ruolean_terminate() {
    if (std::exception_ptr e = std::current_exception()) {
        try {
            std::rethrow_exception(e);
        } catch (std::exception const& ex) {
            std::fflush(stdout);
            std::fprintf(stderr, "%s\n", ex.what());
            std::exit(1);
        } catch (...) {
        }
    }
    std::abort();
}

extern "C" void ruolean_install_terminate() { std::set_terminate(ruolean_terminate); }
