module Repairs
  class JobsController < ActionController::API
    def index
      render json: [{ id: 1, state: 'open' }]
    end

    def show
      render json: { id: params[:id].to_i, state: 'open' }
    end
  end
end
