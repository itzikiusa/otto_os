module Club
  class CommentsController < ApplicationController
    def index
      render json: []
    end

    def create
      render json: { text: params[:text] }, status: :created
    end
  end
end
