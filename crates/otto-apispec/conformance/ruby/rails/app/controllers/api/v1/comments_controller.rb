module Api
  module V1
    class CommentsController < BaseController
      def index
        render json: []
      end

      def create
        render json: { boat: params[:boat_id], text: params.require(:text) }, status: :created
      end
    end
  end
end
