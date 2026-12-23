Repairs::Engine.routes.draw do
  root to: 'jobs#index'
  resources :jobs, only: :show
end
