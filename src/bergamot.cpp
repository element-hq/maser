// A C face for bergamot-translator (bergamot.sh builds it into the library): a model from a
// YAML config, a text through it.
#include <cstring>
#include <memory>
#include <string>
#include <vector>
#include "common/logging.h"
#include "translator/parser.h"
#include "translator/service.h"
#include "translator/translation_model.h"
using namespace marian::bergamot;
typedef std::shared_ptr<TranslationModel> Model;
extern "C" {
void *berg_model(const char *yaml) {
  // (Marian would abort the process on a file it cannot make sense of.)
  marian::setThrowExceptionOnAbort(true);
  try {
    return new Model(std::make_shared<TranslationModel>(parseOptionsFromString(yaml, false)));
  } catch (...) {
    return nullptr;
  }
}
// `text` through `model` (and then `pivot`, where there is one); the caller frees with berg_free.
char *berg_translate(void *model, void *pivot, const char *text) {
  static BlockingService service{BlockingService::Config{}};
  try {
    std::vector<std::string> in{text};
    std::vector<ResponseOptions> opts(1);
    auto out = pivot ? service.pivotMultiple(*(Model *)model, *(Model *)pivot, std::move(in), opts)
                     : service.translateMultiple(*(Model *)model, std::move(in), opts);
    return strdup(out[0].target.text.c_str());
  } catch (...) {
    return nullptr;
  }
}
void berg_free(char *s) { free(s); }
}
