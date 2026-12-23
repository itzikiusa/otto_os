class AccountsController < ApplicationController
  def show
    render json: { name: 'Kim' }
  end

  def create
    render json: { name: params[:name] }, status: :created
  end

  def update
    render json: { name: params[:name] }
  end

  def destroy
    head :no_content
  end
end
