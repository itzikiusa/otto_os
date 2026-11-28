// Whether "Apply code changes" is rebuilding: the Java bridge serves no other request
// meanwhile, so Continue / Pause / Step wait for it (Stop does not).
export const hotSwapRun = $state({ busy: false });
