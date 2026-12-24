package book

import (
	"net/http"

	"lending/internal/logic/book"
	"lending/internal/svc"
	"lending/internal/types"

	"github.com/zeromicro/go-zero/rest/httpx"
)

func ListBooksHandler(svcCtx *svc.ServiceContext) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		var req types.ListBooksReq
		if err := httpx.Parse(r, &req); err != nil {
			httpx.ErrorCtx(r.Context(), w, err)
			return
		}

		l := book.NewBookLogic(r.Context(), svcCtx)
		resp, err := l.ListBooks(&req)
		if err != nil {
			httpx.ErrorCtx(r.Context(), w, err)
		} else {
			httpx.OkJsonCtx(r.Context(), w, resp)
		}
	}
}
