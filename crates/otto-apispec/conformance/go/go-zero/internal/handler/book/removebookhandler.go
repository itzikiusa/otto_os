package book

import (
	"net/http"

	"lending/internal/logic/book"
	"lending/internal/svc"
	"lending/internal/types"

	"github.com/zeromicro/go-zero/rest/httpx"
)

func RemoveBookHandler(svcCtx *svc.ServiceContext) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		var req types.BookIdReq
		if err := httpx.Parse(r, &req); err != nil {
			httpx.ErrorCtx(r.Context(), w, err)
			return
		}

		l := book.NewBookLogic(r.Context(), svcCtx)
		err := l.RemoveBook(&req)
		if err != nil {
			httpx.ErrorCtx(r.Context(), w, err)
		} else {
			httpx.Ok(w)
		}
	}
}
