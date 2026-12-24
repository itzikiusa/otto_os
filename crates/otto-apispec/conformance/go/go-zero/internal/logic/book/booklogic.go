package book

import (
	"context"
	"errors"

	"lending/internal/svc"
	"lending/internal/types"

	"github.com/zeromicro/go-zero/core/logx"
)

type BookLogic struct {
	logx.Logger
	ctx    context.Context
	svcCtx *svc.ServiceContext
}

func NewBookLogic(ctx context.Context, svcCtx *svc.ServiceContext) *BookLogic {
	return &BookLogic{Logger: logx.WithContext(ctx), ctx: ctx, svcCtx: svcCtx}
}

func (l *BookLogic) ListBooks(req *types.ListBooksReq) (resp *types.ListBooksResp, err error) {
	return &types.ListBooksResp{
		Items: []types.Book{{Id: 1, Title: "by " + req.Author, Copies: 1, Shelf: types.Shelf{Room: "A", Row: 2}}},
		Page:  req.Page,
		Trace: req.TraceId,
	}, nil
}

func (l *BookLogic) GetBook(req *types.BookIdReq) (resp *types.Book, err error) {
	if req.BookId == 0 {
		return nil, errors.New("no such book")
	}
	return &types.Book{Id: req.BookId, Title: "Dune"}, nil
}

func (l *BookLogic) AddBook(req *types.AddBookReq) (resp *types.Book, err error) {
	return &types.Book{Id: 1, Title: req.Title, Isbn: req.Isbn, Copies: req.Copies, Shelf: req.Shelf}, nil
}

func (l *BookLogic) SetCover(req *types.CoverReq) (resp *types.CoverResp, err error) {
	return &types.CoverResp{BookId: req.BookId, Style: req.Style}, nil
}

func (l *BookLogic) RemoveBook(req *types.BookIdReq) error { return nil }
