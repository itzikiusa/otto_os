class ProfilesController < ApplicationController
  def show
    render json: { name: 'Kim' }
  end

  def edit
    render plain: 'a form'
  end

  def update
    render json: { name: params.dig(:profile, :name) }
  end
end
