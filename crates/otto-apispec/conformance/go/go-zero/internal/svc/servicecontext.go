package svc

import (
	"lending/internal/config"
	"lending/internal/middleware"

	"github.com/zeromicro/go-zero/rest"
)

type ServiceContext struct {
	Config          config.Config
	AuditMiddleware rest.Middleware
}

func NewServiceContext(c config.Config) *ServiceContext {
	return &ServiceContext{Config: c, AuditMiddleware: middleware.NewAuditMiddleware().Handle}
}
